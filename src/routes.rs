//! HTTP API and server-rendered HTML route registration for WASI Mailer.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use chrono::{Datelike, NaiveDate, Utc};
use chrono_tz::Tz;
use http::{StatusCode, header};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use wasi_forge::auth::{
    DEFAULT_SESSION_COOKIE, DEFAULT_SESSION_TTL_SECS, DbSessionStore, SessionStore,
    build_session_cookie, clear_session_cookie, extract_session_token, password,
};
use wasi_forge::db::SqlValue;
use wasi_forge::db::{Database, SqlDialect, migration_status, run_migrations};
use wasi_forge::error::{ForgeError, Result, ValidationErrors};
use wasi_forge::http_client::HttpRequest;
use wasi_forge::mail::OutboundEmail;
use wasi_forge::middleware::{
    BoxFuture, Middleware, Next, OriginCsrfMiddleware, RequestIdMiddleware,
    SecurityHeadersMiddleware,
};
use wasi_forge::queue::QueueProducer;
use wasi_forge::rate_limit::{RateLimiter, enforce_rate_limit};
use wasi_forge::realtime::{EventPublisher, RealtimeEvent};
use wasi_forge::response::{Binary, Html, IntoResponse, Json, Redirect, Response, append_header};
use wasi_forge::storage::ObjectStore;
use wasi_forge::{PageRequest, Request, Router};

use crate::access::{MailboxPermission, UserRole, resolve_mailbox_scope};
use crate::admin::{
    BrandingInput, CreateUserInput, ForwardingInput, GrantAccessInput, MIN_PASSWORD_LEN,
    create_forwarding_rule, create_user_with_mailbox, delete_forwarding_rule, get_domain_branding,
    get_workspace_branding, grant_mailbox_access, list_forwarding_rules, list_users,
    revoke_mailbox_access, upsert_domain_branding,
};
use crate::audit;
use crate::aws;
use crate::backup::{BackupDocument, export_backup, import_mbox, restore_backup};
use crate::booking::{
    BookingEventInput, compute_slots, delete_booking_event, find_public_booking_event,
    list_booking_events, load_busy_times, local_day_bounds, save_booking_event,
};
use crate::drive::{
    cancel_drive_upload, complete_drive_upload, create_drive_folder, create_public_drive_share,
    delete_drive_file, delete_drive_folder, download_drive_file, download_public_drive_share,
    drive_breadcrumbs, find_public_drive_share, grant_drive_file_access, list_all_drive_folders,
    list_drive_files, list_drive_files_in_folder, list_drive_folders, move_drive_file,
    preview_public_drive_share, replace_drive_file, start_drive_upload, store_drive_upload_part,
    update_drive_folder, upload_drive_file_in_folder, zip_drive_files,
};
use crate::general::{GeneralSettings, load_general, save_general};
#[cfg(all(not(target_arch = "wasm32"), feature = "serve"))]
use crate::import::process_import_job_chunk;
use crate::inbound::ingest_raw_email;
use crate::jmap::{JmapRequest, build_jmap_session, execute_jmap};
use crate::mfa::{
    PasskeyAssertionInput, RegisterPasskeyInput, enroll_totp, issue_passkey_challenge,
    list_passkeys, regenerate_recovery_codes, register_passkey, verify_and_enable_totp,
    verify_mfa_or_recovery, verify_passkey_assertion,
};
#[cfg(not(target_arch = "wasm32"))]
use crate::outbound::process_outbound_job;
use crate::outbound::{
    DraftInput, SendInput, delete_draft, retry_outbound_job, save_draft, send_message,
    send_message_from_alias, update_draft,
};
use crate::pim::{
    CalendarEventInput, ContactInput, block_sender_for_user, create_calendar_event, create_contact,
    delete_calendar_event, delete_contact, list_calendar_events, list_contact_recent_emails,
    list_contacts, render_icalendar, render_vcard, set_contact_blocked, update_contact,
};
use crate::prefs::{get_prefs, put_prefs};
use crate::providers::{MailTransportResolver, verify_relay_signature, verify_svix_signature};
use crate::repo::{
    MailView, MessageSummary, User, ensure_system_folders, find_user_by_id, find_user_for_login,
    get_attachment, get_message_detail, get_message_detail_with_options, is_safe_inline_mime,
    list_accessible_mailboxes, list_folders, list_messages, message_counts, move_message_to_folder,
    set_message_read, set_message_starred, set_thread_read,
};
use crate::rules::{
    InboxRule, MessageFacts, RuleAction, RuleActionKind, RuleCondition, RuleMatchMode,
    apply_rule_actions, evaluate,
};
use crate::sanitize::sanitize_email_html;
use crate::search::search_messages_scoped;
use crate::views::booking::render_public_booking_page;
use crate::views::{
    ComposeAlias, ComposePrefill, ShellContext, render_admin_mailbox_detail_page,
    render_admin_section_page, render_calendar_page, render_compose_page, render_contacts_page,
    render_drive_page, render_forgot_password_page, render_inbox_page, render_login_page,
    render_mailbox_detail_page, render_message_page, render_onboarding_page, render_register_page,
    render_registration_closed_page, render_reset_password_page, render_search_page,
    render_settings_page, render_setup_domain_page, render_setup_page,
    render_setup_page_with_values, render_setup_system_page,
};

static DNS_STATUS_CACHE: OnceLock<Mutex<HashMap<String, (Instant, serde_json::Value)>>> =
    OnceLock::new();

fn dns_status_cache_key(state: &AppState, domain_id: &str) -> String {
    format!("{:p}:{domain_id}", Arc::as_ptr(&state.db))
}

fn invalidate_dns_status(state: &AppState, domain_id: &str) -> Result<()> {
    DNS_STATUS_CACHE
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .map_err(|_| ForgeError::Internal("DNS cache lock poisoned".to_owned()))?
        .remove(&dns_status_cache_key(state, domain_id));
    Ok(())
}

const APP_CSS: &str = include_str!("../static/app.css");
const APP_JS: &str = include_str!("../static/app.js");
const SERVICE_WORKER_JS: &str = include_str!("../static/sw.js");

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

/// Shared application dependencies injected into WASI Mailer route handlers.
pub struct AppState {
    /// Database backend (D1 or SQLite).
    pub db: Arc<dyn Database>,
    /// Object storage backend (R2, local FS, or memory).
    pub store: Arc<dyn ObjectStore>,
    /// Queue used for durable background work.
    pub queue: Arc<dyn QueueProducer>,
    /// Resolves outbound transports for each sender domain.
    pub transport_resolver: Arc<dyn MailTransportResolver>,
    /// Mockable HTTP client for external provider APIs.
    pub provider_http: Arc<dyn wasi_forge::http_client::HttpClient>,
    /// Cloudflare Workers AI binding, when running inside Workers.
    #[cfg(feature = "workers")]
    pub workers_ai: Option<worker::Ai>,
    /// Optional deployment-specific Web Push contact URI.
    pub vapid_subject: Option<String>,
    /// Optional Workers environment fallback for Cloudflare control-plane operations.
    #[cfg(target_arch = "wasm32")]
    pub cloudflare_api_token: Option<String>,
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
    /// Whether the app encryption key came from the development fallback secret.
    pub secret_is_default: bool,
    /// Raw HMAC key from `WASI_MAILER_RELAY_SECRET` for signed inbound relay requests.
    pub relay_secret: Option<Vec<u8>>,
    /// Allowed origins for cookie-authenticated mutations.
    pub allowed_origins: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct EmailTemplateInput {
    name: String,
    #[serde(default)]
    subject: String,
    #[serde(default)]
    body_html: String,
    #[serde(default)]
    body_text: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
struct StoredAgentConfig {
    #[serde(default)]
    provider: crate::agent::Provider,
    #[serde(default)]
    model: String,
    #[serde(default)]
    api_key_encrypted: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    account_id: String,
    #[serde(default = "agent_default_temperature")]
    temperature: f32,
    #[serde(default = "agent_default_max_tokens")]
    max_tokens: u32,
    #[serde(default)]
    monthly_token_budget: u64,
}

impl Default for StoredAgentConfig {
    fn default() -> Self {
        Self {
            provider: crate::agent::Provider::Local,
            model: String::new(),
            api_key_encrypted: String::new(),
            base_url: String::new(),
            account_id: String::new(),
            temperature: agent_default_temperature(),
            max_tokens: agent_default_max_tokens(),
            monthly_token_budget: 0,
        }
    }
}

fn agent_default_temperature() -> f32 {
    0.2
}

fn agent_default_max_tokens() -> u32 {
    1024
}

#[derive(Debug, Deserialize)]
struct AgentConfigInput {
    provider: crate::agent::Provider,
    #[serde(default)]
    model: String,
    #[serde(default)]
    api_key: String,
    #[serde(default)]
    base_url: String,
    #[serde(default)]
    account_id: String,
    temperature: f32,
    max_tokens: u32,
    monthly_token_budget: u64,
}

#[derive(Debug, Deserialize)]
struct AgentTestInput {
    #[serde(default)]
    provider: Option<crate::agent::Provider>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    temperature: Option<f32>,
}

#[derive(Debug, Deserialize)]
struct MailboxAgentSettingsInput {
    mailbox_id: String,
    enabled: bool,
    #[serde(default)]
    instructions: String,
    #[serde(default)]
    allowed_tools: Vec<String>,
    #[serde(default = "agent_require_approval")]
    require_approval_before_send: bool,
}

fn agent_require_approval() -> bool {
    true
}

async fn load_stored_agent_config(db: &dyn Database) -> Result<StoredAgentConfig> {
    let sql = match db.dialect() {
        SqlDialect::Mysql => {
            "SELECT `value` AS setting_value FROM app_settings WHERE `key` = 'ai_agent'"
        }
        SqlDialect::Sqlite | SqlDialect::Postgres => {
            "SELECT value AS setting_value FROM app_settings WHERE key = 'ai_agent'"
        }
    };
    let Some(row) = db.query_one(sql, &[]).await? else {
        return Ok(StoredAgentConfig::default());
    };
    serde_json::from_str(&row.text("setting_value")?)
        .map_err(|error| ForgeError::Internal(format!("parse AI agent settings failed: {error}")))
}

async fn agent_month_start(db_timestamp: i64) -> i64 {
    chrono::DateTime::<Utc>::from_timestamp(db_timestamp, 0)
        .and_then(|date| NaiveDate::from_ymd_opt(date.year(), date.month(), 1))
        .and_then(|date| date.and_hms_opt(0, 0, 0))
        .map(|date| date.and_utc().timestamp())
        .unwrap_or(db_timestamp.saturating_sub(31 * 86_400))
}

async fn agent_price_table(db: &dyn Database) -> Result<serde_json::Value> {
    let sql = match db.dialect() {
        SqlDialect::Mysql => {
            "SELECT `value` AS setting_value FROM app_settings WHERE `key` = 'ai_model_prices'"
        }
        SqlDialect::Sqlite | SqlDialect::Postgres => {
            "SELECT value AS setting_value FROM app_settings WHERE key = 'ai_model_prices'"
        }
    };
    let Some(row) = db.query_one(sql, &[]).await? else {
        return Ok(serde_json::json!({}));
    };
    serde_json::from_str(&row.text("setting_value")?)
        .map_err(|error| ForgeError::Internal(format!("parse AI model prices failed: {error}")))
}

async fn record_agent_usage(
    db: &dyn Database,
    user_id: &str,
    model: &str,
    request_type: &str,
    input_tokens: u64,
    output_tokens: u64,
    now: i64,
) -> Result<()> {
    let prices = agent_price_table(db).await?;
    let cost = crate::agent::calculate_cost_micros(model, input_tokens, output_tokens, &prices);
    let id = password::generate_opaque_token("aiu")?;
    db.execute(
        "INSERT INTO ai_usage (id, user_id, model, request_type, input_tokens, output_tokens, cost_micros, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            SqlValue::from(id.as_str()),
            SqlValue::from(user_id),
            SqlValue::from(model),
            SqlValue::from(request_type),
            SqlValue::from(i64::try_from(input_tokens).unwrap_or(i64::MAX)),
            SqlValue::from(i64::try_from(output_tokens).unwrap_or(i64::MAX)),
            SqlValue::from(i64::try_from(cost).unwrap_or(i64::MAX)),
            SqlValue::from(now),
        ],
    )
    .await?;
    Ok(())
}

async fn complete_agent_provider_detailed(
    state: &AppState,
    config: &crate::agent::ProviderConfig,
    messages: &[crate::agent::ChatMessage],
    tools: &[serde_json::Value],
) -> std::result::Result<crate::agent::Completion, crate::agent::ProviderFailure> {
    #[cfg(feature = "workers")]
    if config.provider == crate::agent::Provider::WorkersAi
        && let Some(ai) = state.workers_ai.as_ref()
    {
        return crate::agent::complete_with_binding(ai, config, messages, tools)
            .await
            .map_err(|error| crate::agent::ProviderFailure {
                status: None,
                message: format!("Workers AI error: {}", error.public_message()),
            });
    }
    crate::agent::complete_detailed(state.provider_http.as_ref(), config, messages, tools).await
}

fn agent_provider_config(
    stored: &StoredAgentConfig,
    secret_key: &[u8; 32],
) -> Result<crate::agent::ProviderConfig> {
    let api_key = if stored.api_key_encrypted.is_empty() {
        String::new()
    } else {
        crate::secret_box::decrypt(secret_key, &stored.api_key_encrypted)?
    };
    let model = if stored.model.trim().is_empty() {
        stored.provider.default_model().to_owned()
    } else {
        stored.model.trim().to_owned()
    };
    Ok(crate::agent::ProviderConfig {
        provider: stored.provider.clone(),
        model,
        api_key,
        base_url: stored.base_url.clone(),
        account_id: stored.account_id.clone(),
        temperature: stored.temperature,
        max_tokens: stored.max_tokens,
        monthly_token_budget: stored.monthly_token_budget,
    })
}

async fn run_agent_connection_test(state: &AppState, req: Request) -> Response {
    let actor = match authenticate_admin(state, &req).await {
        Ok(actor) => actor,
        Err(error) => return error.into_response(),
    };
    let input: AgentTestInput = match req.json() {
        Ok(input) => input,
        Err(error) => return error.into_response(),
    };
    if input.model.as_ref().is_some_and(|model| model.len() > 255)
        || input.api_key.as_ref().is_some_and(|key| key.len() > 16_384)
        || input.account_id.as_ref().is_some_and(|id| id.len() > 100)
        || input.base_url.as_ref().is_some_and(|url| url.len() > 500)
        || input.temperature.is_some_and(|temperature| {
            !temperature.is_finite() || !(0.0..=2.0).contains(&temperature)
        })
    {
        return ForgeError::BadRequest("invalid AI agent test configuration".to_owned())
            .into_response();
    }
    let stored = match load_stored_agent_config(state.db.as_ref()).await {
        Ok(config) => config,
        Err(error) => return error.into_response(),
    };
    let mut config = match agent_provider_config(&stored, &state.secret_key) {
        Ok(config) => config,
        Err(error) => return error.into_response(),
    };
    if let Some(provider) = input.provider {
        config.provider = provider;
    }
    if let Some(model) = input.model {
        config.model = model.trim().to_owned();
    }
    if let Some(key) = input.api_key
        && !key.trim().is_empty()
    {
        config.api_key = key.trim().to_owned();
    }
    if let Some(base_url) = input.base_url {
        config.base_url = base_url.trim().trim_end_matches('/').to_owned();
    }
    if let Some(account_id) = input.account_id {
        config.account_id = account_id.trim().to_owned();
    }
    if let Some(temperature) = input.temperature {
        config.temperature = temperature;
    }
    if config.model.trim().is_empty() {
        config.model = config.provider.default_model().to_owned();
    }
    config.max_tokens = 16;
    if let Err(error) = crate::agent::validate_base_url(&config.provider, &config.base_url) {
        return error.into_response();
    }
    let provider = serde_json::to_value(&config.provider)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned());
    let messages = [
        crate::agent::ChatMessage {
            role: "system".to_owned(),
            content: "You are a connectivity check.".to_owned(),
            tool_calls: None,
            tool_call_id: None,
            attachments: Vec::new(),
        },
        crate::agent::ChatMessage {
            role: "user".to_owned(),
            content: "Reply with the single word OK.".to_owned(),
            tool_calls: None,
            tool_call_id: None,
            attachments: Vec::new(),
        },
    ];
    let started = Instant::now();
    let result = complete_agent_provider_detailed(state, &config, &messages, &[]).await;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    match result {
        Ok(completion) => {
            let input_tokens = if completion.input_tokens == 0 {
                u64::try_from(
                    messages
                        .iter()
                        .map(|message| message.content.len())
                        .sum::<usize>()
                        .div_ceil(4),
                )
                .unwrap_or(0)
            } else {
                completion.input_tokens
            };
            let output_tokens = if completion.output_tokens == 0 {
                u64::try_from(completion.text.len().div_ceil(4)).unwrap_or(0)
            } else {
                completion.output_tokens
            };
            if let Err(error) = record_agent_usage(
                state.db.as_ref(),
                &actor.id,
                &config.model,
                "connection-test",
                input_tokens,
                output_tokens,
                state.clock.now_unix(),
            )
            .await
            {
                return error.into_response();
            }
            audit_request(
                state,
                &req,
                Some(&actor.id),
                "admin.ai.connection_test",
                Some(("ai_provider", provider.as_str())),
                serde_json::json!({
                    "provider":provider,
                    "model":config.model,
                    "ok":true,
                    "latency_ms":latency_ms,
                }),
            )
            .await;
            Json(serde_json::json!({
                "ok": true,
                "provider": provider,
                "model": config.model,
                "latency_ms": latency_ms,
                "reply": completion.text,
            }))
            .into_response()
        }
        Err(failure) => {
            let status = failure.status.unwrap_or(StatusCode::BAD_GATEWAY.as_u16());
            audit_request(
                state,
                &req,
                Some(&actor.id),
                "admin.ai.connection_test",
                Some(("ai_provider", provider.as_str())),
                serde_json::json!({
                    "provider":provider,
                    "model":config.model,
                    "ok":false,
                    "status":status,
                    "latency_ms":latency_ms,
                }),
            )
            .await;
            Json(serde_json::json!({
                "ok": false,
                "status": status,
                "error": failure.message,
            }))
            .into_response()
        }
    }
}

pub(crate) async fn load_agent_provider_config(
    db: &dyn Database,
    secret_key: &[u8; 32],
) -> Result<crate::agent::ProviderConfig> {
    let stored = load_stored_agent_config(db).await?;
    agent_provider_config(&stored, secret_key)
}

#[derive(Debug, Deserialize)]
struct ComposeSendRequest {
    #[serde(flatten)]
    input: SendInput,
    send_at: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct BookingSubmission {
    name: String,
    email: String,
    starts_at: i64,
    timezone: String,
    #[serde(default)]
    website: String,
}

fn booking_confirmation_email(
    from: &str,
    to: &str,
    subject: &str,
    icalendar: &str,
) -> Result<OutboundEmail> {
    let id = password::generate_opaque_token("bookmail")?;
    let message_id = format!("<{id}@wasi-mailer>");
    let boundary = format!("mailer-{id}");
    let body =
        STANDARD.encode(b"Your appointment is confirmed. The calendar invitation is attached.\n");
    let icalendar = STANDARD.encode(icalendar.as_bytes());
    let subject = subject
        .chars()
        .filter(|character| !matches!(character, '\r' | '\n'))
        .collect::<String>();
    let raw_mime = format!(
        "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: {message_id}\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{body}\r\n--{boundary}\r\nContent-Type: text/calendar; charset=utf-8; method=REQUEST; name=\"invite.ics\"\r\nContent-Disposition: attachment; filename=\"invite.ics\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{icalendar}\r\n--{boundary}--\r\n"
    );
    Ok(OutboundEmail {
        envelope_from: from.to_owned(),
        envelope_to: vec![to.to_owned()],
        message_id,
        raw_mime: Bytes::from(raw_mime),
    })
}

async fn booking_host_timezone(db: &dyn Database, user_id: &str) -> Result<Tz> {
    let preferences = get_prefs(db, user_id).await?;
    if let Some(timezone) = preferences.time_zone
        && let Ok(timezone) = timezone.parse::<Tz>()
    {
        return Ok(timezone);
    }
    load_general(db)
        .await?
        .default_timezone
        .parse::<Tz>()
        .map_err(|_| ForgeError::Internal("workspace default timezone is invalid".to_owned()))
}

#[derive(Debug, Deserialize)]
struct LoginPayload {
    email: String,
    password: String,
}

#[derive(Debug, Deserialize)]
struct RegistrationPayload {
    display_name: String,
    email: String,
    password: String,
    #[serde(default)]
    invite_token: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RegistrationQuery {
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OnboardingPayload {
    display_name: String,
    time_zone: String,
    theme: String,
}

#[derive(Debug, Deserialize)]
struct InvitePayload {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    expires_in_days: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct ForgotPasswordPayload {
    email: String,
}

#[derive(Debug, Default, Deserialize)]
struct ForgotPasswordQuery {
    sent: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ResetPasswordQuery {
    token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ResetPasswordPayload {
    token: String,
    password: String,
    confirm_password: String,
}

#[derive(Debug, Deserialize)]
struct DomainProvidersInput {
    sending_provider: String,
    receiving_provider: String,
    #[serde(default)]
    credentials: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct CreateDomainInput {
    name: String,
    #[serde(default)]
    dns_mode: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SetupDomainPayload {
    hostname: String,
    local_part: String,
    display_name: String,
}

struct CreatedDomain {
    id: String,
    name: String,
    dns_mode: String,
}

#[derive(Debug, Deserialize)]
struct UpdateDomainInput {
    name: String,
    dns_mode: String,
}

#[derive(Debug, Deserialize)]
struct DomainTestEmailInput {
    to: String,
}

#[derive(Debug, Deserialize)]
struct MxConflictCheckInput {
    receiving_provider: String,
    #[serde(default)]
    confirmed: bool,
}

#[derive(Debug, Deserialize)]
struct DohResponse {
    #[serde(rename = "Status")]
    status: u16,
    #[serde(rename = "Answer", default)]
    answers: Vec<DohAnswer>,
}

#[derive(Debug, Deserialize)]
struct DohAnswer {
    #[serde(rename = "type")]
    record_type: u16,
    data: String,
}

#[derive(Debug, Deserialize)]
struct CloudflareDnsApplyInput {
    confirm: bool,
}

#[derive(Debug, Clone, Serialize)]
struct CloudflareDnsChange {
    action: String,
    record_id: Option<String>,
    record_type: String,
    name: String,
    current: Option<String>,
    expected: String,
}

fn mask_provider_secret(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(secret) => {
            let suffix: String = secret
                .chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            serde_json::Value::String(format!("••••{suffix}"))
        }
        serde_json::Value::Array(values) => {
            serde_json::Value::Array(values.iter().map(mask_provider_secrets).collect())
        }
        serde_json::Value::Object(values) => serde_json::Value::Object(
            values
                .iter()
                .map(|(key, value)| (key.clone(), mask_provider_secrets(value)))
                .collect(),
        ),
        _ => serde_json::Value::Null,
    }
}

fn is_provider_secret_key(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    key == "username"
        || key == "password"
        || key.contains("secret")
        || key.ends_with("_token")
        || key == "api_key"
        || key.ends_with("_api_key")
        || key == "access_key_id"
}

fn mask_provider_secrets(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::Object(values) => serde_json::Value::Object(
            values
                .iter()
                .map(|(key, value)| {
                    (
                        key.clone(),
                        if is_provider_secret_key(key) {
                            mask_provider_secret(value)
                        } else {
                            mask_provider_secrets(value)
                        },
                    )
                })
                .collect(),
        ),
        serde_json::Value::Array(values) => {
            serde_json::Value::Array(values.iter().map(mask_provider_secrets).collect())
        }
        _ => value.clone(),
    }
}

async fn domain_provider_settings(state: &AppState, domain_id: &str) -> Result<serde_json::Value> {
    let Some(domain) = state
        .db
        .query_one(
            "SELECT id, sending_provider, receiving_provider FROM domains WHERE id = ?",
            &[wasi_forge::db::SqlValue::from(domain_id)],
        )
        .await?
    else {
        return Err(ForgeError::NotFound("domain not found".to_owned()));
    };
    let mut credentials = serde_json::Map::new();
    for row in state
        .db
        .query(
            "SELECT provider, state_box FROM domain_provider_state WHERE domain_id = ? ORDER BY provider",
            &[wasi_forge::db::SqlValue::from(domain_id)],
        )
        .await?
    {
        let clear = crate::secret_box::decrypt(&state.secret_key, &row.text("state_box")?)?;
        let value: serde_json::Value = serde_json::from_str(&clear)
            .map_err(|_| ForgeError::Internal("stored provider configuration is invalid".to_owned()))?;
        credentials.insert(row.text("provider")?, mask_provider_secrets(&value));
    }
    Ok(serde_json::json!({
        "domain_id": domain.text("id")?,
        "sending_provider": domain.text("sending_provider")?,
        "receiving_provider": domain.text("receiving_provider")?,
        "credentials": credentials,
    }))
}

fn validate_domain_name(value: &str) -> Result<String> {
    let name = value.trim().trim_end_matches('.').to_ascii_lowercase();
    if name.len() > 253
        || name.is_empty()
        || name.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
    {
        return Err(ForgeError::BadRequest("invalid domain name".to_owned()));
    }
    Ok(name)
}

async fn create_domain_record(
    state: &AppState,
    raw_name: &str,
    dns_mode: &str,
) -> Result<CreatedDomain> {
    let name = validate_domain_name(raw_name)?;
    if !matches!(dns_mode, "manual" | "cloudflare") {
        return Err(ForgeError::BadRequest(
            "dns_mode must be manual or cloudflare".to_owned(),
        ));
    }
    if state
        .db
        .query_one(
            "SELECT id FROM domains WHERE lower(name) = lower(?)",
            &[wasi_forge::db::SqlValue::from(name.as_str())],
        )
        .await?
        .is_some()
    {
        return Err(ForgeError::Conflict("domain already exists".to_owned()));
    }
    let id = password::generate_opaque_token("dom")?;
    state
        .db
        .execute(
            "INSERT INTO domains (id, name, sending_provider, receiving_provider, dns_mode, status, created_at)
             VALUES (?, ?, 'none', 'none', ?, 'pending', ?)",
            &[
                wasi_forge::db::SqlValue::from(id.as_str()),
                wasi_forge::db::SqlValue::from(name.as_str()),
                wasi_forge::db::SqlValue::from(dns_mode),
                wasi_forge::db::SqlValue::from(state.clock.now_unix()),
            ],
        )
        .await?;
    Ok(CreatedDomain {
        id,
        name,
        dns_mode: dns_mode.to_owned(),
    })
}

async fn create_mailbox_record(
    state: &AppState,
    domain_id: &str,
    address: &str,
    display_name: &str,
    owner_id: &str,
) -> Result<String> {
    let id = password::generate_opaque_token("mb")?;
    let now = state.clock.now_unix();
    state
        .db
        .execute(
            "INSERT INTO mailboxes (id, domain_id, address, display_name, is_shared, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
            &[
                wasi_forge::db::SqlValue::from(id.as_str()),
                wasi_forge::db::SqlValue::from(domain_id),
                wasi_forge::db::SqlValue::from(address),
                wasi_forge::db::SqlValue::from(display_name),
                wasi_forge::db::SqlValue::from(false),
                wasi_forge::db::SqlValue::from(now),
            ],
        )
        .await?;
    state
        .db
        .execute(
            "INSERT INTO mailbox_members (mailbox_id, user_id, permission, created_at)
             VALUES (?, ?, 'full_access', ?)",
            &[
                wasi_forge::db::SqlValue::from(id.as_str()),
                wasi_forge::db::SqlValue::from(owner_id),
                wasi_forge::db::SqlValue::from(now),
            ],
        )
        .await?;
    ensure_system_folders(state.db.as_ref(), &id).await?;
    Ok(id)
}

async fn first_domain_setup_available(state: &AppState) -> Result<bool> {
    let row = state
        .db
        .query_one("SELECT COUNT(*) AS count FROM domains", &[])
        .await?
        .ok_or_else(|| ForgeError::Internal("domains count returned no row".to_owned()))?;
    Ok(row.i64("count")? == 0)
}

async fn check_setup_storage(state: &AppState) -> Result<()> {
    let token = password::generate_opaque_token("probe")?;
    let key = format!("setup/probe-{}", token.trim_start_matches("probe_"));
    let contents = Bytes::from_static(b"wasi-mailer setup probe");
    if let Err(error) = state
        .store
        .put(&key, contents.clone(), Some("text/plain"))
        .await
    {
        let _ = state.store.delete(&key).await;
        return Err(error);
    }
    let stored = state.store.get(&key).await;
    let deleted = state.store.delete(&key).await;
    deleted?;
    let stored = stored?;
    if stored.is_some_and(|object| object.bytes == contents) {
        Ok(())
    } else {
        Err(ForgeError::Internal(
            "object storage probe could not be read back".to_owned(),
        ))
    }
}

async fn setup_system_ready(state: &AppState) -> Result<bool> {
    let statuses = migration_status(state.db.as_ref(), crate::schema::MIGRATIONS).await?;
    if statuses.iter().any(|status| status.applied_at.is_none()) {
        return Ok(false);
    }
    Ok(check_setup_storage(state).await.is_ok())
}

async fn load_provider_credentials(
    state: &AppState,
    domain_id: &str,
    provider: &str,
) -> Result<serde_json::Value> {
    let Some(row) = state
        .db
        .query_one(
            "SELECT state_box FROM domain_provider_state WHERE domain_id = ? AND provider = ?",
            &[
                wasi_forge::db::SqlValue::from(domain_id),
                wasi_forge::db::SqlValue::from(provider),
            ],
        )
        .await?
    else {
        return Ok(serde_json::json!({}));
    };
    let clear = crate::secret_box::decrypt(&state.secret_key, &row.text("state_box")?)?;
    serde_json::from_str(&clear)
        .map_err(|_| ForgeError::Internal("stored provider configuration is invalid".to_owned()))
}

fn merge_masked_credentials(
    existing: &serde_json::Value,
    incoming: Option<&serde_json::Value>,
) -> serde_json::Value {
    let Some(serde_json::Value::Object(incoming)) = incoming else {
        return existing.clone();
    };
    let mut merged = existing.as_object().cloned().unwrap_or_default();
    for (key, value) in incoming {
        let keep_existing = value
            .as_str()
            .is_some_and(|value| value.is_empty() || value.starts_with("••••"));
        if keep_existing && merged.contains_key(key) {
            continue;
        }
        let next = match (merged.get(key), value) {
            (Some(serde_json::Value::Object(old)), serde_json::Value::Object(new)) => {
                merge_masked_credentials(
                    &serde_json::Value::Object(old.clone()),
                    Some(&serde_json::Value::Object(new.clone())),
                )
            }
            _ => value.clone(),
        };
        merged.insert(key.clone(), next);
    }
    serde_json::Value::Object(merged)
}

async fn update_domain_provider_settings(
    state: &AppState,
    domain_id: &str,
    input: &DomainProvidersInput,
) -> Result<serde_json::Value> {
    let sending_provider = input.sending_provider.trim().to_ascii_lowercase();
    let receiving_provider = input.receiving_provider.trim().to_ascii_lowercase();
    let valid_provider = |provider: &str| {
        matches!(
            provider,
            "none" | "memory" | "resend" | "ses" | "smtp" | "cloudflare"
        )
    };
    if !valid_provider(&sending_provider) || !valid_provider(&receiving_provider) {
        return Err(ForgeError::BadRequest(
            "provider must be one of none, memory, resend, ses, smtp, or cloudflare".to_owned(),
        ));
    }
    if state
        .db
        .query_one(
            "SELECT id FROM domains WHERE id = ?",
            &[wasi_forge::db::SqlValue::from(domain_id)],
        )
        .await?
        .is_none()
    {
        return Err(ForgeError::NotFound("domain not found".to_owned()));
    }
    let mut selected = Vec::new();
    for provider in [&sending_provider, &receiving_provider] {
        let provider = provider.as_str();
        if matches!(provider, "resend" | "ses" | "smtp" | "cloudflare")
            && !selected.contains(&provider)
        {
            selected.push(provider);
        }
    }
    for provider in &selected {
        #[cfg(target_arch = "wasm32")]
        if *provider == "cloudflare" {
            continue;
        }
        let incoming = input
            .credentials
            .as_ref()
            .filter(|value| value.is_object())
            .and_then(|all| {
                all.get(*provider)
                    .filter(|value| value.is_object())
                    .or(Some(all))
            });
        let previous = load_provider_credentials(state, domain_id, provider).await?;
        let credentials = merge_masked_credentials(&previous, incoming);
        if !credentials.is_object()
            || credentials
                .as_object()
                .is_some_and(serde_json::Map::is_empty)
        {
            return Err(ForgeError::BadRequest(format!(
                "{provider} credentials are required"
            )));
        }
        if !credentials.is_object() {
            return Err(ForgeError::BadRequest(format!(
                "{provider} credentials are required"
            )));
        }
        match *provider {
            "resend" => {
                if credentials
                    .get("api_key")
                    .and_then(serde_json::Value::as_str)
                    .is_none_or(|value| value.trim().is_empty())
                {
                    return Err(ForgeError::BadRequest(
                        "Resend API key is required".to_owned(),
                    ));
                }
                if receiving_provider == "resend"
                    && credentials
                        .get("webhook_secret")
                        .and_then(serde_json::Value::as_str)
                        .is_none_or(|value| value.trim().is_empty())
                {
                    return Err(ForgeError::BadRequest(
                        "Resend webhook secret is required for inbound mail".to_owned(),
                    ));
                }
            }
            "ses" => {
                let aws_credentials = crate::aws::AwsCredentials::from_value(&credentials)?;
                crate::aws::validate_credentials(
                    state.provider_http.as_ref(),
                    &aws_credentials,
                    state.clock.now_unix(),
                )
                .await?;
            }
            "smtp" => {
                let host = credentials
                    .get("host")
                    .and_then(serde_json::Value::as_str)
                    .filter(|host| {
                        !host.trim().is_empty()
                            && !host.bytes().any(|byte| {
                                byte.is_ascii_whitespace()
                                    || matches!(byte, b'/' | b'\\' | b'@' | b':')
                            })
                    });
                let port = credentials
                    .get("port")
                    .and_then(serde_json::Value::as_u64)
                    .is_some_and(|port| (1..=u64::from(u16::MAX)).contains(&port));
                let tls = credentials
                    .get("tls")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|tls| matches!(tls, "starttls" | "tls" | "none"));
                let username = credentials
                    .get("username")
                    .and_then(serde_json::Value::as_str);
                let password = credentials
                    .get("password")
                    .and_then(serde_json::Value::as_str);
                if host.is_none()
                    || !port
                    || !tls
                    || username.is_some() != password.is_some()
                    || username.is_some_and(str::is_empty)
                    || password.is_some_and(str::is_empty)
                {
                    return Err(ForgeError::BadRequest(
                        "SMTP requires a host, port, TLS mode, and paired authentication credentials"
                            .to_owned(),
                    ));
                }
            }
            "cloudflare" => {
                let account_id = credentials
                    .get("account_id")
                    .and_then(serde_json::Value::as_str)
                    .filter(|account_id| !account_id.trim().is_empty());
                let api_token = credentials
                    .get("api_token")
                    .and_then(serde_json::Value::as_str)
                    .filter(|api_token| !api_token.trim().is_empty());
                let (Some(_account_id), Some(api_token)) = (account_id, api_token) else {
                    return Err(ForgeError::BadRequest(
                        "Cloudflare account ID and API token are required".to_owned(),
                    ));
                };
                crate::cloudflare_send::CloudflareMailTransport::validate_token(
                    state.provider_http.as_ref(),
                    api_token,
                )
                .await?;
            }
            _ => {}
        }
        let clear = serde_json::to_string(&credentials).map_err(|error| {
            ForgeError::Internal(format!("serialize provider credentials: {error}"))
        })?;
        let state_box = crate::secret_box::encrypt(&state.secret_key, &clear)?;
        let existing = state
            .db
            .query_one(
                "SELECT domain_id FROM domain_provider_state WHERE domain_id = ? AND provider = ?",
                &[
                    wasi_forge::db::SqlValue::from(domain_id),
                    wasi_forge::db::SqlValue::from(*provider),
                ],
            )
            .await?;
        if existing.is_some() {
            state
                .db
                .execute(
                    "UPDATE domain_provider_state SET state_box = ?, updated_at = ? WHERE domain_id = ? AND provider = ?",
                    &[
                        wasi_forge::db::SqlValue::from(state_box.as_str()),
                        wasi_forge::db::SqlValue::from(state.clock.now_unix()),
                        wasi_forge::db::SqlValue::from(domain_id),
                        wasi_forge::db::SqlValue::from(*provider),
                    ],
                )
                .await?;
        } else {
            state
                .db
                .execute(
                    "INSERT INTO domain_provider_state (domain_id, provider, state_box, updated_at) VALUES (?, ?, ?, ?)",
                    &[
                        wasi_forge::db::SqlValue::from(domain_id),
                        wasi_forge::db::SqlValue::from(*provider),
                        wasi_forge::db::SqlValue::from(state_box.as_str()),
                        wasi_forge::db::SqlValue::from(state.clock.now_unix()),
                    ],
                )
                .await?;
        }
    }
    for provider in ["resend", "ses", "smtp", "cloudflare"] {
        if !selected.contains(&provider) {
            state
                .db
                .execute(
                    "DELETE FROM domain_provider_state WHERE domain_id = ? AND provider = ?",
                    &[
                        wasi_forge::db::SqlValue::from(domain_id),
                        wasi_forge::db::SqlValue::from(provider),
                    ],
                )
                .await?;
        }
    }
    state
        .db
        .execute(
            "UPDATE domains SET sending_provider = ?, receiving_provider = ? WHERE id = ?",
            &[
                wasi_forge::db::SqlValue::from(sending_provider.as_str()),
                wasi_forge::db::SqlValue::from(receiving_provider.as_str()),
                wasi_forge::db::SqlValue::from(domain_id),
            ],
        )
        .await?;
    invalidate_dns_status(state, domain_id)?;
    domain_provider_settings(state, domain_id).await
}

fn encode_dns_query(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_') {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

async fn dns_values(state: &AppState, name: &str, record_type: u16) -> Result<Vec<String>> {
    let type_name = match record_type {
        5 => "CNAME",
        15 => "MX",
        16 => "TXT",
        _ => {
            return Err(ForgeError::Internal(
                "unsupported DNS record type".to_owned(),
            ));
        }
    };
    let response = state
        .provider_http
        .send(wasi_forge::http_client::HttpRequest {
            method: "GET".to_owned(),
            url: format!(
                "https://cloudflare-dns.com/dns-query?name={}&type={type_name}",
                encode_dns_query(name)
            ),
            headers: vec![("accept".to_owned(), "application/dns-json".to_owned())],
            body: Bytes::new(),
        })
        .await?;
    if !(200..300).contains(&response.status) {
        return Err(ForgeError::Internal(format!(
            "DNS-over-HTTPS lookup failed with HTTP {}",
            response.status
        )));
    }
    let result: DohResponse = serde_json::from_slice(&response.body)
        .map_err(|_| ForgeError::Internal("invalid DNS-over-HTTPS response".to_owned()))?;
    if result.status != 0 && result.status != 3 {
        return Err(ForgeError::Internal(format!(
            "DNS-over-HTTPS returned DNS status {}",
            result.status
        )));
    }
    Ok(result
        .answers
        .into_iter()
        .filter(|answer| answer.record_type == record_type)
        .map(|answer| answer.data)
        .collect())
}

fn dns_status(expected: &str, live: &[String]) -> &'static str {
    if live.is_empty() {
        return "missing";
    }
    let expected = expected.to_ascii_lowercase();
    if expected.starts_with("provider-managed")
        || expected.starts_with("configure in")
        || live
            .iter()
            .any(|value| value.to_ascii_lowercase().contains(&expected))
    {
        "pass"
    } else {
        "fail"
    }
}

fn mx_owner(values: &[String]) -> &'static str {
    let joined = values.join(" ").to_ascii_lowercase();
    if joined.contains("resend") {
        "resend"
    } else if joined.contains("amazonaws.com") {
        "ses"
    } else if joined.contains("cloudflare.net") {
        "cloudflare"
    } else if values.is_empty() {
        "none"
    } else {
        "external"
    }
}

async fn domain_dns_status(state: &AppState, domain_id: &str) -> Result<serde_json::Value> {
    let cache = DNS_STATUS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let cache_key = dns_status_cache_key(state, domain_id);
    if let Some((saved_at, value)) = cache
        .lock()
        .map_err(|_| ForgeError::Internal("DNS cache lock poisoned".to_owned()))?
        .get(&cache_key)
        .cloned()
        && saved_at.elapsed() < Duration::from_secs(5 * 60)
    {
        return Ok(value);
    }
    let domain = state
        .db
        .query_one(
            "SELECT name, sending_provider, receiving_provider FROM domains WHERE id = ?",
            &[wasi_forge::db::SqlValue::from(domain_id)],
        )
        .await?
        .ok_or_else(|| ForgeError::NotFound("domain not found".to_owned()))?;
    let name = domain.text("name")?;
    let sending = domain.text("sending_provider")?;
    let receiving = domain.text("receiving_provider")?;
    let mx = dns_values(state, &name, 15).await?;
    let root_txt = dns_values(state, &name, 16).await?;
    let dmarc_txt = dns_values(state, &format!("_dmarc.{name}"), 16).await?;
    let (dkim_name, dkim_expected) = if sending == "resend" {
        (
            format!("resend._domainkey.{name}"),
            "Configure in Resend".to_owned(),
        )
    } else if sending == "ses" {
        let credentials = load_provider_credentials(state, domain_id, "ses").await?;
        let selector = credentials
            .get("dkim_selector")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("selector");
        let expected = credentials
            .get("dkim_target")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| "Configure in SES".to_owned());
        (format!("{selector}._domainkey.{name}"), expected)
    } else if sending == "cloudflare" {
        (
            format!("cf1._domainkey.{name}"),
            "Configure in Cloudflare".to_owned(),
        )
    } else {
        (
            format!("default._domainkey.{name}"),
            "Configure in your sending provider".to_owned(),
        )
    };
    let mut dkim_live = dns_values(state, &dkim_name, 5).await?;
    dkim_live.extend(dns_values(state, &dkim_name, 16).await?);
    let (return_name, return_type, return_expected) = if sending == "ses" {
        let credentials = load_provider_credentials(state, domain_id, "ses").await?;
        let region = credentials
            .get("region")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("us-east-1");
        (
            format!("mail.{name}"),
            15,
            format!("feedback-smtp.{region}.amazonses.com"),
        )
    } else if sending == "resend" {
        (format!("send.{name}"), 5, "send.resend.com".to_owned())
    } else {
        (
            format!("return.{name}"),
            5,
            "Provider-managed return-path".to_owned(),
        )
    };
    let return_live = dns_values(state, &return_name, return_type).await?;
    let mx_expected = match receiving.as_str() {
        "ses" => {
            let credentials = load_provider_credentials(state, domain_id, "ses").await?;
            let region = credentials
                .get("region")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("us-east-1");
            format!("inbound-smtp.{region}.amazonaws.com")
        }
        "resend" => "mx1.resend.com".to_owned(),
        "cloudflare" => "route1.mx.cloudflare.net".to_owned(),
        _ => "Provider-managed MX target".to_owned(),
    };
    let spf_expected = match sending.as_str() {
        "resend" | "ses" => "v=spf1 include:amazonses.com ~all".to_owned(),
        "cloudflare" => "v=spf1 include:_spf.mx.cloudflare.net ~all".to_owned(),
        _ => "Provider-managed SPF record".to_owned(),
    };
    let spf_live = root_txt
        .into_iter()
        .filter(|value| value.to_ascii_lowercase().contains("v=spf1"))
        .collect::<Vec<_>>();
    let records = [
        ("MX", name.clone(), mx_expected.clone(), mx.clone()),
        ("SPF", name.clone(), spf_expected.clone(), spf_live),
        ("DKIM", dkim_name, dkim_expected.clone(), dkim_live),
        (
            "DMARC",
            format!("_dmarc.{name}"),
            "v=DMARC1; p=none".to_owned(),
            dmarc_txt,
        ),
        (
            "Return-path",
            return_name,
            return_expected.clone(),
            return_live,
        ),
    ];
    let records = records
        .into_iter()
        .map(|(kind, record_name, expected, live)| {
            serde_json::json!({
                "kind":kind,
                "name":record_name,
                "expected":expected,
                "live":if live.is_empty() { "Missing".to_owned() } else { live.join(", ") },
                "status":dns_status(&expected,&live),
            })
        })
        .collect::<Vec<_>>();
    let result = serde_json::json!({
        "domain_id":domain_id,
        "domain":name,
        "source":"Cloudflare DNS-over-HTTPS",
        "mx_owner":mx_owner(&mx),
        "records":records,
    });
    cache
        .lock()
        .map_err(|_| ForgeError::Internal("DNS cache lock poisoned".to_owned()))?
        .insert(cache_key, (Instant::now(), result.clone()));
    Ok(result)
}

fn cloudflare_api_error(error: crate::cloudflare_api::CloudflareApiError) -> ForgeError {
    use crate::cloudflare_api::CloudflareApiError as Error;
    let message = error.to_string();
    match error {
        Error::MissingToken => ForgeError::BadRequest(message),
        Error::Unauthorized | Error::Forbidden => ForgeError::Forbidden(message),
        Error::NotFound => ForgeError::NotFound(message),
        Error::RateLimited => ForgeError::TooManyRequests {
            retry_after_secs: 60,
        },
        Error::Api { .. } | Error::Transport | Error::Decode => ForgeError::Internal(message),
    }
}

async fn cloudflare_api_for_domain(
    state: &AppState,
    domain_id: &str,
) -> Result<(
    crate::cloudflare_api::CloudflareApi,
    crate::cloudflare_api::Zone,
)> {
    let domain = state
        .db
        .query_one(
            "SELECT name, receiving_provider FROM domains WHERE id = ?",
            &[wasi_forge::db::SqlValue::from(domain_id)],
        )
        .await?
        .ok_or_else(|| ForgeError::NotFound("domain not found".to_owned()))?;
    if domain.text("receiving_provider")? != "cloudflare" {
        return Err(ForgeError::BadRequest(
            "Cloudflare DNS and Email Routing require Cloudflare as the receiving provider"
                .to_owned(),
        ));
    }
    let name = domain.text("name")?;
    let credentials = load_provider_credentials(state, domain_id, "cloudflare").await?;
    let token = credentials
        .get("api_token")
        .and_then(serde_json::Value::as_str)
        .filter(|token| !token.trim().is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            #[cfg(not(target_arch = "wasm32"))]
            {
                std::env::var("CLOUDFLARE_API_TOKEN")
                    .ok()
                    .filter(|token| !token.trim().is_empty())
            }
            #[cfg(target_arch = "wasm32")]
            {
                state
                    .cloudflare_api_token
                    .clone()
                    .filter(|token| !token.trim().is_empty())
            }
        })
        .ok_or_else(|| {
            ForgeError::BadRequest("Cloudflare API token is not configured".to_owned())
        })?;
    let api = crate::cloudflare_api::CloudflareApi::new(Arc::clone(&state.provider_http), token)
        .map_err(cloudflare_api_error)?;
    let zone = api
        .zone_by_name(&name)
        .await
        .map_err(cloudflare_api_error)?
        .ok_or_else(|| ForgeError::NotFound("Cloudflare zone not found".to_owned()))?;
    Ok((api, zone))
}

async fn sync_cloudflare_address(state: &AppState, address: &str, enabled: bool) -> Result<()> {
    let Some((_, domain_name)) = address.rsplit_once('@') else {
        return Ok(());
    };
    let Some(domain) = state
        .db
        .query_one(
            "SELECT id, receiving_provider FROM domains WHERE lower(name) = ?",
            &[wasi_forge::db::SqlValue::from(
                domain_name.to_ascii_lowercase(),
            )],
        )
        .await?
    else {
        return Ok(());
    };
    if domain.text("receiving_provider")? != "cloudflare" {
        return Ok(());
    }
    let domain_id = domain.text("id")?;
    let (api, zone) = cloudflare_api_for_domain(state, &domain_id).await?;
    let rules = api
        .list_email_routing_rules(&zone.id)
        .await
        .map_err(cloudflare_api_error)?;
    let matching = rules
        .into_iter()
        .filter(|rule| {
            rule.matchers.iter().any(|matcher| {
                matcher.get("field").and_then(serde_json::Value::as_str) == Some("to")
                    && matcher.get("value").and_then(serde_json::Value::as_str) == Some(address)
            })
        })
        .collect::<Vec<_>>();
    if enabled {
        if matching.is_empty() {
            let worker = cloudflare_worker_name();
            api.create_worker_rule(&zone.id, address, &worker)
                .await
                .map_err(cloudflare_api_error)?;
        }
    } else {
        for rule in matching {
            api.delete_email_routing_rule(&zone.id, &rule.id)
                .await
                .map_err(cloudflare_api_error)?;
        }
    }
    Ok(())
}

async fn sync_cloudflare_catch_all(state: &AppState, domain_id: &str, enabled: bool) -> Result<()> {
    let provider = state
        .db
        .query_one(
            "SELECT receiving_provider FROM domains WHERE id = ?",
            &[wasi_forge::db::SqlValue::from(domain_id)],
        )
        .await?
        .ok_or_else(|| ForgeError::NotFound("domain not found".to_owned()))?;
    if provider.text("receiving_provider")? != "cloudflare" {
        return Ok(());
    }
    let (api, zone) = cloudflare_api_for_domain(state, domain_id).await?;
    let worker = cloudflare_worker_name();
    api.set_catch_all_worker(&zone.id, &worker, enabled)
        .await
        .map(|_| ())
        .map_err(cloudflare_api_error)
}

fn cloudflare_worker_name() -> String {
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::env::var("WASI_MAILER_EMAIL_WORKER").unwrap_or_else(|_| "wasi-mailer".to_owned())
    }
    #[cfg(target_arch = "wasm32")]
    {
        "wasi-mailer".to_owned()
    }
}

async fn cloudflare_dns_plan(
    state: &AppState,
    domain_id: &str,
    api: &crate::cloudflare_api::CloudflareApi,
    zone_id: &str,
) -> Result<Vec<CloudflareDnsChange>> {
    let live = domain_dns_status(state, domain_id).await?;
    let records = api
        .list_dns_records(zone_id)
        .await
        .map_err(cloudflare_api_error)?;
    let mut changes = Vec::new();
    for expected in live["records"].as_array().into_iter().flatten() {
        let name = expected["name"].as_str().unwrap_or_default();
        let content = expected["expected"].as_str().unwrap_or_default();
        let kind = expected["kind"].as_str().unwrap_or_default();
        if name.is_empty()
            || content.is_empty()
            || content.starts_with("Configure ")
            || content.starts_with("Provider-managed ")
        {
            continue;
        }
        let record_type = match kind {
            "MX" => "MX",
            "SPF" | "DKIM" | "DMARC" => "TXT",
            "Return-path" => {
                if content.contains("amazonses.com") {
                    "MX"
                } else {
                    "CNAME"
                }
            }
            _ => continue,
        };
        let existing = records
            .iter()
            .find(|record| record.record_type == record_type && record.name == name);
        if existing.is_some_and(|record| {
            record
                .content
                .trim_matches('"')
                .eq_ignore_ascii_case(content)
        }) {
            continue;
        }
        changes.push(CloudflareDnsChange {
            action: if existing.is_some() {
                "update".to_owned()
            } else {
                "create".to_owned()
            },
            record_id: existing.map(|record| record.id.clone()),
            record_type: record_type.to_owned(),
            name: name.to_owned(),
            current: existing.map(|record| record.content.clone()),
            expected: content.to_owned(),
        });
    }
    Ok(changes)
}

#[derive(Debug, Deserialize)]
struct AdminAccountProfileInput {
    display_name: String,
    email: String,
    role: String,
}

#[derive(Debug, Deserialize)]
struct AdminAccountStatusInput {
    disabled: bool,
}

#[derive(Debug, Deserialize)]
struct AdminAccountPasswordInput {
    password: String,
}

#[derive(Debug, Deserialize)]
struct AdminAccountPermissionsInput {
    permissions: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct AdminPrimaryTransferInput {
    user_id: String,
}

#[derive(Debug, Deserialize)]
struct AdminAccountMailboxInput {
    mailbox_id: String,
    permission: String,
}

#[derive(Debug, Deserialize)]
struct AdminMailboxCreateInput {
    local_part: String,
    domain_id: String,
    owner_id: String,
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct AdminMailboxDeleteInput {
    confirm_address: String,
}

#[derive(Debug, Deserialize)]
struct AdminMailboxCatchAllInput {
    enabled: bool,
}

#[derive(Debug, Deserialize)]
struct AdminMailboxAliasInput {
    address: String,
    #[serde(default)]
    display_name: String,
}

#[derive(Debug, Deserialize)]
struct AdminRoutingRuleInput {
    domain_id: String,
    phase: String,
    match_field: String,
    match_value: String,
    action: String,
    #[serde(default)]
    action_value: Option<String>,
    #[serde(default)]
    mailbox_id: Option<String>,
    #[serde(default = "default_routing_priority")]
    priority: i64,
    #[serde(default = "default_enabled")]
    enabled: bool,
}

#[derive(Debug, Deserialize)]
struct AdminRoutingTestInput {
    from: String,
    to: String,
}

fn default_routing_priority() -> i64 {
    100
}

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Default, Deserialize)]
struct AdminAccountsQuery {
    search: Option<String>,
    role: Option<String>,
    status: Option<String>,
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
struct RuleInput {
    mailbox_id: String,
    name: String,
    #[serde(default = "default_rule_enabled")]
    enabled: bool,
    #[serde(default = "default_rule_priority")]
    priority: i64,
    #[serde(default)]
    match_mode: RuleMatchMode,
    conditions: Vec<RuleCondition>,
    actions: Vec<RuleAction>,
}

fn default_rule_enabled() -> bool {
    true
}

fn default_rule_priority() -> i64 {
    100
}

#[derive(Debug, Deserialize)]
struct RuleMailboxQuery {
    mailbox_id: String,
}

#[derive(Debug, Deserialize)]
struct RuleReorderInput {
    mailbox_id: String,
    ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct RuleApplyInput {
    mailbox_id: String,
}

#[derive(Debug, Deserialize)]
struct MailboxSettingsInput {
    display_name: String,
    #[serde(default)]
    signature: String,
}

#[derive(Debug, Deserialize)]
struct MailboxSharingInput {
    email: String,
    permission: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct ImapImportInput {
    pub(crate) mailbox_id: String,
    pub(crate) host: String,
    pub(crate) port: u16,
    #[serde(default)]
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) tls: bool,
    pub(crate) username: String,
    pub(crate) password: String,
    #[serde(default = "default_imap_folder")]
    pub(crate) folder: String,
}

fn default_imap_folder() -> String {
    "INBOX".to_owned()
}

#[derive(Debug, Deserialize)]
struct BulkMessagesPayload {
    ids: Vec<String>,
    action: String,
    folder_slug: Option<String>,
    until: Option<i64>,
    #[serde(default)]
    thread: bool,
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

fn validation_error(field: &str, message: &str) -> ForgeError {
    let mut errors = ValidationErrors::new();
    errors.add(field, message);
    ForgeError::Validation(errors)
}

fn settings_validation_response(field: &str, message: &str) -> Response {
    let mut response =
        Json(serde_json::json!({ "error": message, "field": field })).into_response();
    *response.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
    response
}

fn decode_inbox_rule(row: &wasi_forge::db::Row) -> Result<InboxRule> {
    Ok(InboxRule {
        id: row.text("id")?,
        mailbox_id: row.text("mailbox_id")?,
        name: row.text("name")?,
        enabled: row.bool("enabled")?,
        priority: row.i64("priority")?,
        match_mode: serde_json::from_str(&row.text("match_mode")?).unwrap_or_default(),
        conditions: serde_json::from_str(&row.text("conditions_json")?).map_err(|error| {
            ForgeError::Internal(format!("stored rule conditions are invalid: {error}"))
        })?,
        actions: serde_json::from_str(&row.text("actions_json")?).map_err(|error| {
            ForgeError::Internal(format!("stored rule actions are invalid: {error}"))
        })?,
    })
}

fn validate_rule_input(input: &RuleInput) -> std::result::Result<(), Response> {
    if input.name.trim().is_empty() || input.name.len() > 80 {
        return Err(settings_validation_response(
            "name",
            "must be between 1 and 80 characters",
        ));
    }
    if input.conditions.is_empty() || input.conditions.len() > 10 {
        return Err(settings_validation_response(
            "conditions",
            "add between 1 and 10 conditions",
        ));
    }
    if input.actions.is_empty() || input.actions.len() > 10 {
        return Err(settings_validation_response(
            "actions",
            "add between 1 and 10 actions",
        ));
    }
    if input
        .conditions
        .iter()
        .any(|condition| condition.value.len() > 500)
    {
        return Err(settings_validation_response(
            "conditions",
            "condition values may not exceed 500 characters",
        ));
    }
    if input.actions.iter().any(|action| action.value.len() > 500) {
        return Err(settings_validation_response(
            "actions",
            "action values may not exceed 500 characters",
        ));
    }
    Ok(())
}

async fn dispatch_import_job(state: Arc<AppState>, job_id: String) -> Result<()> {
    #[cfg(all(target_arch = "wasm32", feature = "workers"))]
    {
        let payload = serde_json::json!({ "kind": "import", "job_id": job_id });
        let bytes = serde_json::to_vec(&payload).map_err(|error| {
            ForgeError::Internal(format!("serialize import job failed: {error}"))
        })?;
        state
            .queue
            .enqueue("outbound", Bytes::from(bytes), None)
            .await?;
    }
    #[cfg(all(not(target_arch = "wasm32"), feature = "serve"))]
    {
        let db = Arc::clone(&state.db);
        let store = Arc::clone(&state.store);
        let clock = Arc::clone(&state.clock);
        tokio::spawn(async move {
            loop {
                match process_import_job_chunk(db.as_ref(), store.as_ref(), &job_id, 200).await {
                    Ok(report) if report.status == "processing" => continue,
                    Ok(_) => break,
                    Err(error) => {
                        let _ = db
                            .execute(
                                "UPDATE import_jobs SET status = 'failed', error = ?, updated_at = ? WHERE id = ? AND status != 'cancelled'",
                                &[
                                    wasi_forge::db::SqlValue::from(error.to_string()),
                                    wasi_forge::db::SqlValue::from(clock.now_unix()),
                                    wasi_forge::db::SqlValue::from(job_id.as_str()),
                                ],
                            )
                            .await;
                        break;
                    }
                }
            }
        });
    }
    #[cfg(not(any(
        all(target_arch = "wasm32", feature = "workers"),
        all(not(target_arch = "wasm32"), feature = "serve")
    )))]
    {
        let payload = serde_json::json!({ "kind": "import", "job_id": job_id });
        let bytes = serde_json::to_vec(&payload).map_err(|error| {
            ForgeError::Internal(format!("serialize import job failed: {error}"))
        })?;
        state
            .queue
            .enqueue("outbound", Bytes::from(bytes), None)
            .await?;
    }
    Ok(())
}

/// Returns whether visitors may request an account (open or invite-only sign-up).
async fn signup_open(state: &AppState) -> bool {
    load_general(state.db.as_ref())
        .await
        .is_ok_and(|general| general.signup_mode != "closed")
}

fn qr_svg(data: &str) -> Result<String> {
    let qr = qrcodegen::QrCode::encode_text(data, qrcodegen::QrCodeEcc::Medium)
        .map_err(|error| ForgeError::BadRequest(format!("could not encode QR data: {error:?}")))?;
    let size = qr.size();
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" role="img" aria-label="QR code"><rect width="100%" height="100%" fill="white"/><path fill="black" d=""#
    );
    for y in 0..size {
        for x in 0..size {
            if qr.get_module(x, y) {
                svg.push_str(&format!("M{x},{y}h1v1h-1z"));
            }
        }
    }
    svg.push_str(r#""/></svg>"#);
    Ok(svg)
}

async fn authenticate(state: &AppState, req: &Request) -> Result<User> {
    if let Some(token) = req.bearer_token() {
        if req.path().starts_with("/api/") || req.path() == "/.well-known/jmap" {
            if let Some(user) = authenticate_admin_api_key(state, req, token).await? {
                return Ok(user);
            }
            return authenticate_api_key(state, req, token, None, None).await;
        }
        return Err(ForgeError::Unauthorized(
            "bearer credentials are only accepted for API routes".to_owned(),
        ));
    }
    if (req.path().starts_with("/api/jmap") || req.path() == "/.well-known/jmap")
        && let Some(header_value) = req.header_str(&header::AUTHORIZATION)
        && let Some(encoded) = header_value.strip_prefix("Basic ")
    {
        let decoded = STANDARD
            .decode(encoded)
            .map_err(|_| ForgeError::Unauthorized("invalid basic credentials".to_owned()))?;
        let decoded = String::from_utf8(decoded)
            .map_err(|_| ForgeError::Unauthorized("invalid basic credentials".to_owned()))?;
        let (email, token) = decoded
            .split_once(':')
            .ok_or_else(|| ForgeError::Unauthorized("invalid basic credentials".to_owned()))?;
        let user = authenticate_api_key(state, req, token, Some("device"), Some(email)).await?;
        if !user.email.eq_ignore_ascii_case(email) {
            return Err(ForgeError::Unauthorized(
                "invalid basic credentials".to_owned(),
            ));
        }
        return Ok(user);
    }
    let Some(token) = extract_session_token(req, DEFAULT_SESSION_COOKIE) else {
        return Err(ForgeError::Unauthorized("missing session".to_owned()));
    };
    let sessions = DbSessionStore::new(state.db.as_ref());
    let Some(verified) = sessions.verify(&token, state.clock.now_unix()).await? else {
        return Err(ForgeError::Unauthorized(
            "invalid or expired session".to_owned(),
        ));
    };
    let Some(user) = find_user_by_id(state.db.as_ref(), &verified.user_id).await? else {
        return Err(ForgeError::Unauthorized("user not found".to_owned()));
    };
    if user.disabled {
        return Err(ForgeError::Unauthorized("account disabled".to_owned()));
    }
    let now = state.clock.now_unix();
    state
        .db
        .execute(
            "UPDATE sessions
             SET user_agent = ?, ip = ?, last_seen_at = ?
             WHERE id = ? AND (last_seen_at IS NULL OR last_seen_at <= ?)",
            &[
                wasi_forge::db::SqlValue::from(
                    req.header_str(&http::HeaderName::from_static("user-agent")),
                ),
                wasi_forge::db::SqlValue::from(request_ip(req)),
                wasi_forge::db::SqlValue::from(now),
                wasi_forge::db::SqlValue::from(verified.session_id.as_str()),
                wasi_forge::db::SqlValue::from(now.saturating_sub(60)),
            ],
        )
        .await?;
    if requires_step_up(req) {
        require_step_up(state, req, &user).await?;
    }
    Ok(user)
}

async fn authenticate_admin(state: &AppState, req: &Request) -> Result<User> {
    let user = authenticate(state, req).await?;
    if user.role != UserRole::Admin {
        return Err(ForgeError::Forbidden("admin role required".to_owned()));
    }
    Ok(user)
}

async fn authenticate_admin_api_key(
    state: &AppState,
    req: &Request,
    token: &str,
) -> Result<Option<User>> {
    let token_hash = password::hash_token_sha256(token);
    let Some(row) = state
        .db
        .query_one(
            "SELECT id, scopes_json FROM admin_api_keys
             WHERE key_hash = ? AND revoked_at IS NULL
               AND (expires_at IS NULL OR expires_at > ?)",
            &[
                wasi_forge::db::SqlValue::from(token_hash.as_str()),
                wasi_forge::db::SqlValue::from(state.clock.now_unix()),
            ],
        )
        .await?
    else {
        return Ok(None);
    };
    let scope = required_admin_api_scope(req).ok_or_else(|| {
        ForgeError::Forbidden("admin API key cannot access this route".to_owned())
    })?;
    let scopes: Vec<String> = serde_json::from_str(&row.text("scopes_json")?).unwrap_or_default();
    if !scopes.iter().any(|granted| granted == scope) {
        return Err(ForgeError::Forbidden(
            "admin API key scope denied".to_owned(),
        ));
    }
    let now = state.clock.now_unix();
    state
        .db
        .execute(
            "UPDATE admin_api_keys SET last_used_at = ?
             WHERE id = ? AND (last_used_at IS NULL OR last_used_at <= ?)",
            &[
                wasi_forge::db::SqlValue::from(now),
                wasi_forge::db::SqlValue::from(row.text("id")?),
                wasi_forge::db::SqlValue::from(now.saturating_sub(60)),
            ],
        )
        .await?;
    let Some(admin) = state
        .db
        .query_one(
            "SELECT id FROM users WHERE role = 'admin' AND disabled = FALSE AND deleted_at IS NULL ORDER BY created_at ASC LIMIT 1",
            &[],
        )
        .await?
    else {
        return Err(ForgeError::Unauthorized(
            "no active administrator is available".to_owned(),
        ));
    };
    find_user_by_id(state.db.as_ref(), &admin.text("id")?)
        .await?
        .map(Some)
        .ok_or_else(|| ForgeError::Unauthorized("admin API key owner not found".to_owned()))
}

fn required_admin_api_scope(req: &Request) -> Option<&'static str> {
    let path = req.path();
    if path == "/api/jmap" || path == "/.well-known/jmap" {
        Some("jmap")
    } else if path.starts_with("/api/messages/send") || path.starts_with("/api/drafts") {
        Some("send")
    } else if path.starts_with("/api/messages")
        || path.starts_with("/api/folders")
        || path.starts_with("/api/search")
        || path.starts_with("/api/attachments")
    {
        Some("messages")
    } else if path.starts_with("/api/admin/users") || path.starts_with("/api/admin/accounts") {
        Some("accounts")
    } else if path.starts_with("/api/admin/domains") || path.starts_with("/api/admin/routing") {
        Some("domains")
    } else if path.starts_with("/api/admin/mailboxes") {
        Some("mailboxes")
    } else if path.starts_with("/api/admin/backup")
        || path.starts_with("/api/admin/backups")
        || path.starts_with("/api/drive")
    {
        Some("storage")
    } else {
        None
    }
}

async fn authenticate_api_key(
    state: &AppState,
    req: &Request,
    token: &str,
    required_kind: Option<&str>,
    expected_email: Option<&str>,
) -> Result<User> {
    let token_hash = password::hash_token_sha256(token);
    let Some(row) = state
        .db
        .query_one(
            "SELECT k.id, k.user_id, k.kind, k.scopes, k.mailbox_ids, u.email, u.disabled
             FROM api_keys k JOIN users u ON u.id = k.user_id
             WHERE k.key_hash = ? AND k.revoked_at IS NULL
               AND (k.expires_at IS NULL OR k.expires_at > ?)",
            &[
                wasi_forge::db::SqlValue::from(token_hash.as_str()),
                wasi_forge::db::SqlValue::from(state.clock.now_unix()),
            ],
        )
        .await?
    else {
        return Err(ForgeError::Unauthorized("invalid API key".to_owned()));
    };
    if let Some(email) = expected_email
        && !row.text("email")?.eq_ignore_ascii_case(email)
    {
        return Err(ForgeError::Unauthorized("invalid API key".to_owned()));
    }
    if let Some(kind) = required_kind
        && row.text("kind")? != kind
    {
        return Err(ForgeError::Unauthorized("invalid API key".to_owned()));
    }
    if row.bool("disabled")? {
        return Err(ForgeError::Unauthorized("invalid API key".to_owned()));
    }
    let scope = required_api_scope(req)
        .ok_or_else(|| ForgeError::Forbidden("API key cannot access this route".to_owned()))?;
    let scopes = row.text("scopes")?;
    if !scopes.split(',').any(|granted| granted == scope) {
        return Err(ForgeError::Forbidden("API key scope denied".to_owned()));
    }
    if let Some(mailbox_ids) = row.opt_text("mailbox_ids")?
        && !mailbox_ids.is_empty()
    {
        let allowed: BTreeSet<&str> = mailbox_ids.split(',').collect();
        if let Some(query) = req.uri().query()
            && let Some(mailbox_id) = query
                .split('&')
                .filter_map(|pair| pair.split_once('='))
                .find_map(|(key, value)| (key == "mailbox_id").then_some(value))
            && !allowed.contains(mailbox_id)
        {
            return Err(ForgeError::Forbidden(
                "API key mailbox restriction denied".to_owned(),
            ));
        }
        if let Ok(body) = req.json::<serde_json::Value>()
            && let Some(mailbox_id) = body.get("mailbox_id").and_then(serde_json::Value::as_str)
            && !allowed.contains(mailbox_id)
        {
            return Err(ForgeError::Forbidden(
                "API key mailbox restriction denied".to_owned(),
            ));
        }
    }
    let now = state.clock.now_unix();
    state
        .db
        .execute(
            "UPDATE api_keys SET last_used_at = ?
             WHERE id = ? AND (last_used_at IS NULL OR last_used_at <= ?)",
            &[
                wasi_forge::db::SqlValue::from(now),
                wasi_forge::db::SqlValue::from(row.text("id")?),
                wasi_forge::db::SqlValue::from(now.saturating_sub(60)),
            ],
        )
        .await?;
    find_user_by_id(state.db.as_ref(), &row.text("user_id")?)
        .await?
        .ok_or_else(|| ForgeError::Unauthorized("API key account not found".to_owned()))
}

fn required_api_scope(req: &Request) -> Option<&'static str> {
    let path = req.path();
    if path == "/api/jmap" || path == "/.well-known/jmap" {
        Some("jmap")
    } else if path.starts_with("/api/messages")
        || path.starts_with("/api/folders")
        || path.starts_with("/api/search")
        || path.starts_with("/api/attachments")
    {
        if req.method() == http::Method::GET {
            Some("messages:read")
        } else {
            Some("messages:write")
        }
    } else if path.starts_with("/api/send") || path.starts_with("/api/drafts") {
        Some("send")
    } else if path.starts_with("/api/contacts") {
        Some("contacts")
    } else if path.starts_with("/api/calendar") {
        Some("calendar")
    } else if path.starts_with("/api/drive") {
        Some("drive")
    } else {
        None
    }
}

fn collapse_conversation_messages(messages: &mut Vec<MessageSummary>) {
    let mut threads = BTreeSet::new();
    messages
        .retain(|message| threads.insert((message.mailbox_id.clone(), message.thread_id.clone())));
}

fn first_json_string(value: &serde_json::Value) -> Option<&str> {
    value.as_str().or_else(|| {
        value
            .as_array()
            .and_then(|values| values.first())
            .and_then(serde_json::Value::as_str)
    })
}

fn raw_message_header(raw: &[u8], name: &str) -> Option<String> {
    String::from_utf8_lossy(raw)
        .lines()
        .take_while(|line| !line.trim().is_empty())
        .find_map(|line| {
            let (header, value) = line.split_once(':')?;
            header
                .trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
}

fn privacy_trimmed_user_agent(user_agent: &str) -> String {
    [
        ("Edg", "Edge"),
        ("CriOS", "Chrome iOS"),
        ("Chrome", "Chrome"),
        ("FxiOS", "Firefox iOS"),
        ("Firefox", "Firefox"),
        ("Safari", "Safari"),
    ]
    .iter()
    .find_map(|(needle, family)| user_agent.contains(needle).then(|| (*family).to_owned()))
    .unwrap_or_else(|| "Other".to_owned())
}

fn unsubscribe_uris(value: &str) -> Vec<String> {
    value
        .split(">,")
        .map(|part| part.trim().trim_matches(['<', '>', ' ']).to_owned())
        .filter(|uri| !uri.is_empty())
        .collect()
}

async fn message_has_unsubscribe(
    state: &AppState,
    scope: &crate::access::MailboxScope,
    message_id: &str,
) -> Result<bool> {
    for mailbox_id in scope.mailbox_ids() {
        let Some(row) = state
            .db
            .query_one(
                "SELECT raw_storage_key FROM messages WHERE id = ? AND mailbox_id = ?",
                &[
                    wasi_forge::db::SqlValue::from(message_id),
                    wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
                ],
            )
            .await?
        else {
            continue;
        };
        let Some(key) = row.opt_text("raw_storage_key")? else {
            return Ok(false);
        };
        let Some(raw) = state.store.get(&key).await? else {
            return Ok(false);
        };
        return Ok(raw_message_header(&raw.bytes, "List-Unsubscribe").is_some());
    }
    Ok(false)
}

fn envelope_address(value: &str) -> Option<String> {
    let first = value.split(',').next()?.trim();
    let address = first
        .split_once('<')
        .and_then(|(_, value)| value.split_once('>').map(|(address, _)| address))
        .unwrap_or(first)
        .trim_matches([' ', '"', '\'']);
    wasi_forge::validation::is_valid_email(address).then(|| address.to_owned())
}

async fn handle_resend_inbound(state: &AppState, req: &Request) -> Result<Response> {
    let svix_id = req
        .header_str(&http::HeaderName::from_static("svix-id"))
        .ok_or_else(|| ForgeError::Unauthorized("missing Svix message ID".to_owned()))?;
    let timestamp = req
        .header_str(&http::HeaderName::from_static("svix-timestamp"))
        .ok_or_else(|| ForgeError::Unauthorized("missing Svix timestamp".to_owned()))?;
    let signature = req
        .header_str(&http::HeaderName::from_static("svix-signature"))
        .ok_or_else(|| ForgeError::Unauthorized("missing Svix signature".to_owned()))?;
    let event: serde_json::Value = serde_json::from_slice(req.body())
        .map_err(|_| ForgeError::BadRequest("invalid Resend webhook JSON".to_owned()))?;
    let data = event
        .get("data")
        .ok_or_else(|| ForgeError::BadRequest("Resend webhook data is missing".to_owned()))?;
    let recipient = data
        .get("to")
        .and_then(first_json_string)
        .ok_or_else(|| ForgeError::BadRequest("Resend recipient is missing".to_owned()))?;
    let domain = recipient
        .rsplit_once('@')
        .map(|(_, domain)| domain.to_ascii_lowercase())
        .ok_or_else(|| ForgeError::BadRequest("Resend recipient is invalid".to_owned()))?;
    let domain_row = state
        .db
        .query_one(
            "SELECT id FROM domains WHERE lower(name) = lower(?) AND receiving_provider = 'resend'",
            &[wasi_forge::db::SqlValue::from(domain.as_str())],
        )
        .await?
        .ok_or_else(|| ForgeError::Unauthorized("Resend inbound is not configured".to_owned()))?;
    let provider_state = state
        .db
        .query_one(
            "SELECT state_box FROM domain_provider_state WHERE domain_id = ? AND provider = 'resend'",
            &[wasi_forge::db::SqlValue::from(domain_row.text("id")?.as_str())],
        )
        .await?
        .ok_or_else(|| ForgeError::Unauthorized("Resend inbound is not configured".to_owned()))?;
    let state_json =
        crate::secret_box::decrypt(&state.secret_key, &provider_state.text("state_box")?)?;
    let credentials: serde_json::Value = serde_json::from_str(&state_json)
        .map_err(|_| ForgeError::Internal("stored Resend credentials are invalid".to_owned()))?;
    let webhook_secret = credentials
        .get("webhook_secret")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            ForgeError::Unauthorized("Resend webhook secret is not configured".to_owned())
        })?;
    verify_svix_signature(
        webhook_secret,
        svix_id,
        timestamp,
        signature,
        req.body(),
        state.clock.now_unix(),
    )?;
    let api_key = credentials
        .get("api_key")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ForgeError::Unauthorized("Resend API key is not configured".to_owned()))?;
    let email_id = data
        .get("email_id")
        .or_else(|| data.get("id"))
        .and_then(serde_json::Value::as_str)
        .filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        })
        .ok_or_else(|| ForgeError::BadRequest("invalid Resend email ID".to_owned()))?;
    let response = state
        .provider_http
        .send(wasi_forge::http_client::HttpRequest {
            method: "GET".to_owned(),
            url: format!("https://api.resend.com/emails/receiving/{email_id}"),
            headers: vec![("authorization".to_owned(), format!("Bearer {api_key}"))],
            body: Bytes::new(),
        })
        .await?;
    if !(200..300).contains(&response.status) {
        return Err(ForgeError::Internal(format!(
            "Resend inbound fetch returned HTTP {}",
            response.status
        )));
    }
    let fetched: serde_json::Value = serde_json::from_slice(&response.body)
        .map_err(|_| ForgeError::Internal("invalid Resend inbound response".to_owned()))?;
    let raw = fetched
        .get("raw")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ForgeError::Internal("Resend response omitted raw MIME".to_owned()))?;
    let sender = fetched
        .get("from")
        .and_then(serde_json::Value::as_str)
        .or_else(|| data.get("from").and_then(serde_json::Value::as_str))
        .and_then(envelope_address)
        .ok_or_else(|| ForgeError::BadRequest("Resend sender is invalid".to_owned()))?;
    let recipient = fetched
        .get("to")
        .and_then(first_json_string)
        .unwrap_or(recipient);
    let job = ingest_raw_email(
        state.store.as_ref(),
        state.queue.as_ref(),
        &sender,
        recipient,
        Bytes::from(raw.to_owned()),
        state.clock.now_unix(),
    )
    .await?;
    let mut response =
        Json(serde_json::json!({ "ok": true, "idempotency_key": job.idempotency_key }))
            .into_response();
    *response.status_mut() = StatusCode::ACCEPTED;
    Ok(response)
}

async fn handle_ses_inbound(state: &AppState, req: &Request) -> Result<Response> {
    let notification: serde_json::Value = serde_json::from_slice(req.body())
        .map_err(|_| ForgeError::BadRequest("invalid SNS notification JSON".to_owned()))?;
    let message_type = notification
        .get("Type")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ForgeError::BadRequest("SNS message type is missing".to_owned()))?;
    let certificate_url = notification
        .get("SigningCertURL")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            ForgeError::Unauthorized("SNS signing certificate URL is missing".to_owned())
        })?;

    if message_type == "SubscriptionConfirmation" {
        let region = aws::sns_region(certificate_url)?;
        aws::validate_sns_certificate_url(certificate_url, &region)?;
        let certificate = state
            .provider_http
            .send(wasi_forge::http_client::HttpRequest {
                method: "GET".to_owned(),
                url: certificate_url.to_owned(),
                headers: Vec::new(),
                body: Bytes::new(),
            })
            .await?;
        if !(200..300).contains(&certificate.status) {
            return Err(ForgeError::Unauthorized(
                "could not fetch SNS signing certificate".to_owned(),
            ));
        }
        aws::verify_sns_signature(&notification, &certificate.body)?;
        let subscribe_url = notification
            .get("SubscribeURL")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ForgeError::BadRequest("SNS subscription URL is missing".to_owned()))?;
        aws::validate_sns_url(subscribe_url, &region)?;
        let confirmation = state
            .provider_http
            .send(wasi_forge::http_client::HttpRequest {
                method: "GET".to_owned(),
                url: subscribe_url.to_owned(),
                headers: Vec::new(),
                body: Bytes::new(),
            })
            .await?;
        if !(200..300).contains(&confirmation.status) {
            return Err(ForgeError::Internal(format!(
                "SNS subscription confirmation returned HTTP {}",
                confirmation.status
            )));
        }
        return Ok(Json(serde_json::json!({ "confirmed": true })).into_response());
    }
    if message_type != "Notification" {
        return Err(ForgeError::BadRequest(
            "unsupported SNS message type".to_owned(),
        ));
    }
    let nested_message = notification
        .get("Message")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ForgeError::BadRequest("SNS message body is missing".to_owned()))?;
    let ses_message: serde_json::Value = serde_json::from_str(nested_message)
        .map_err(|_| ForgeError::BadRequest("invalid SES notification body".to_owned()))?;
    let mail = ses_message
        .get("mail")
        .ok_or_else(|| ForgeError::BadRequest("SES mail metadata is missing".to_owned()))?;
    let recipient = mail
        .get("destination")
        .and_then(first_json_string)
        .ok_or_else(|| ForgeError::BadRequest("SES destination is missing".to_owned()))?;
    let domain = recipient
        .rsplit_once('@')
        .map(|(_, domain)| domain.to_ascii_lowercase())
        .ok_or_else(|| ForgeError::BadRequest("SES recipient is invalid".to_owned()))?;
    let domain_row = state
        .db
        .query_one(
            "SELECT id FROM domains WHERE lower(name) = lower(?) AND receiving_provider = 'ses'",
            &[wasi_forge::db::SqlValue::from(domain.as_str())],
        )
        .await?
        .ok_or_else(|| ForgeError::Unauthorized("SES inbound is not configured".to_owned()))?;
    let provider_state = state
        .db
        .query_one(
            "SELECT state_box FROM domain_provider_state WHERE domain_id = ? AND provider = 'ses'",
            &[wasi_forge::db::SqlValue::from(
                domain_row.text("id")?.as_str(),
            )],
        )
        .await?
        .ok_or_else(|| ForgeError::Unauthorized("SES inbound is not configured".to_owned()))?;
    let clear = crate::secret_box::decrypt(&state.secret_key, &provider_state.text("state_box")?)?;
    let value: serde_json::Value = serde_json::from_str(&clear)
        .map_err(|_| ForgeError::Internal("stored SES credentials are invalid".to_owned()))?;
    let credentials = aws::AwsCredentials::from_value(&value)?;
    aws::validate_sns_certificate_url(certificate_url, &credentials.region)?;
    let certificate = state
        .provider_http
        .send(wasi_forge::http_client::HttpRequest {
            method: "GET".to_owned(),
            url: certificate_url.to_owned(),
            headers: Vec::new(),
            body: Bytes::new(),
        })
        .await?;
    if !(200..300).contains(&certificate.status) {
        return Err(ForgeError::Unauthorized(
            "could not fetch SNS signing certificate".to_owned(),
        ));
    }
    aws::verify_sns_signature(&notification, &certificate.body)?;

    let raw_mime = if let Some(raw) = ses_message
        .get("rawMime")
        .or_else(|| ses_message.get("content"))
        .and_then(serde_json::Value::as_str)
    {
        Bytes::from(raw.to_owned())
    } else if let Some(encoded) = ses_message
        .get("rawMimeBase64")
        .and_then(serde_json::Value::as_str)
    {
        Bytes::from(
            STANDARD
                .decode(encoded)
                .map_err(|_| ForgeError::BadRequest("invalid inline SES MIME".to_owned()))?,
        )
    } else {
        let action = ses_message
            .get("receipt")
            .and_then(|receipt| receipt.get("action"))
            .ok_or_else(|| ForgeError::BadRequest("SES S3 receipt action is missing".to_owned()))?;
        let bucket = action
            .get("bucketName")
            .and_then(serde_json::Value::as_str)
            .or(credentials.inbound_bucket.as_deref())
            .ok_or_else(|| ForgeError::BadRequest("SES S3 bucket is missing".to_owned()))?;
        let object_key = action
            .get("objectKey")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| ForgeError::BadRequest("SES S3 object key is missing".to_owned()))?;
        let url = aws::s3_object_url(bucket, object_key, &credentials.region)?;
        let request = aws::signed_request_with_headers(
            "GET",
            &url,
            &[(
                "x-amz-content-sha256".to_owned(),
                hex::encode(sha2::Sha256::digest([])),
            )],
            &[],
            "s3",
            &credentials,
            state.clock.now_unix(),
        )?;
        let response = state.provider_http.send(request).await?;
        if !(200..300).contains(&response.status) {
            return Err(ForgeError::Internal(format!(
                "SES S3 fetch returned HTTP {}",
                response.status
            )));
        }
        response.body
    };
    let sender = mail
        .get("source")
        .and_then(serde_json::Value::as_str)
        .and_then(envelope_address)
        .ok_or_else(|| ForgeError::BadRequest("SES source address is invalid".to_owned()))?;
    let job = ingest_raw_email(
        state.store.as_ref(),
        state.queue.as_ref(),
        &sender,
        recipient,
        raw_mime,
        state.clock.now_unix(),
    )
    .await?;
    let mut response =
        Json(serde_json::json!({ "ok": true, "idempotency_key": job.idempotency_key }))
            .into_response();
    *response.status_mut() = StatusCode::ACCEPTED;
    Ok(response)
}

async fn enqueue_outbound_message(state: &AppState, message_id: &str) -> Result<()> {
    let now = state.clock.now_unix();
    let due_at = state
        .db
        .query_one(
            "SELECT next_attempt_at FROM outbound_jobs WHERE message_id = ? AND status = 'queued'",
            &[wasi_forge::db::SqlValue::from(message_id)],
        )
        .await?
        .and_then(|row| row.opt_i64("next_attempt_at").ok().flatten())
        .unwrap_or(now);
    let delay_seconds = due_at.saturating_sub(now).max(0);
    #[cfg(target_arch = "wasm32")]
    {
        let payload = serde_json::to_vec(&serde_json::json!({
            "kind": "outbound",
            "message_id": message_id,
            "delaySeconds": delay_seconds
        }))
        .map_err(|error| ForgeError::Internal(format!("serialize outbound job: {error}")))?;
        state
            .queue
            .enqueue("outbound", Bytes::from(payload), Some(message_id))
            .await?;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let db = Arc::clone(&state.db);
        let store = Arc::clone(&state.store);
        let transport = Arc::clone(&state.transport_resolver);
        let clock = Arc::clone(&state.clock);
        let id = message_id.to_owned();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(
                u64::try_from(delay_seconds).unwrap_or(0),
            ))
            .await;
            let _ = process_outbound_job(
                db.as_ref(),
                store.as_ref(),
                transport.as_ref(),
                &id,
                clock.now_unix(),
            )
            .await;
        });
    }
    Ok(())
}

async fn handle_relay_inbound(state: &AppState, req: &Request) -> Result<Response> {
    let timestamp = req
        .header_str(&http::HeaderName::from_static("x-wasi-mailer-timestamp"))
        .ok_or_else(|| ForgeError::Unauthorized("missing relay timestamp".to_owned()))?;
    let signature = req
        .header_str(&http::HeaderName::from_static("x-wasi-mailer-signature"))
        .ok_or_else(|| ForgeError::Unauthorized("missing relay signature".to_owned()))?;
    let relay_secret = state.relay_secret.as_deref().ok_or_else(|| {
        ForgeError::BadRequest("inbound relay secret is not configured".to_owned())
    })?;
    verify_relay_signature(
        relay_secret,
        timestamp,
        signature,
        req.body(),
        state.clock.now_unix(),
    )?;
    let sender = raw_message_header(req.body(), "From")
        .and_then(|value| envelope_address(&value))
        .ok_or_else(|| ForgeError::BadRequest("raw MIME From address is missing".to_owned()))?;
    let recipient = raw_message_header(req.body(), "To")
        .and_then(|value| envelope_address(&value))
        .ok_or_else(|| ForgeError::BadRequest("raw MIME To address is missing".to_owned()))?;
    let job = ingest_raw_email(
        state.store.as_ref(),
        state.queue.as_ref(),
        &sender,
        &recipient,
        Bytes::copy_from_slice(req.body()),
        state.clock.now_unix(),
    )
    .await?;
    let mut response =
        Json(serde_json::json!({ "ok": true, "idempotency_key": job.idempotency_key }))
            .into_response();
    *response.status_mut() = StatusCode::ACCEPTED;
    Ok(response)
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
        meta.clone(),
        request_ip(req),
        state.clock.now_unix(),
    )
    .await;
    let webhook_event = match action {
        "admin.mailbox.create" => Some("mailbox.created"),
        "admin.user.create" => Some("account.created"),
        _ => None,
    };
    if let Some(event) = webhook_event {
        publish_webhook_event(
            state,
            event,
            serde_json::json!({
                "action": action,
                "actor_id": actor,
                "target": target.map(|(kind, id)| serde_json::json!({ "kind": kind, "id": id })),
                "metadata": meta,
            }),
        )
        .await;
    }
}

async fn publish_webhook_event(state: &AppState, event: &str, payload: serde_json::Value) {
    let Ok(http) = crate::webhooks::runtime_http_client() else {
        return;
    };
    let now = state.clock.now_unix();
    if crate::webhooks::dispatch_event(
        state.db.as_ref(),
        http.as_ref(),
        &state.secret_key,
        event,
        &payload,
        now,
    )
    .await
    .is_ok()
    {
        let _ =
            crate::webhooks::enqueue_retries(state.db.as_ref(), state.queue.as_ref(), now).await;
    }
}

fn parse_date_bound(value: Option<&str>, end_of_day: bool) -> Option<i64> {
    let mut parts = value?.split('-');
    let year = parts.next()?.parse::<i64>().ok()?;
    let month = parts.next()?.parse::<i64>().ok()?;
    let day = parts.next()?.parse::<i64>().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let adjusted_year = year - if month <= 2 { 1 } else { 0 };
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year - 399
    } / 400;
    let year_of_era = adjusted_year - era * 400;
    let adjusted_month = month + if month > 2 { -3 } else { 9 };
    let day_of_year = (153 * adjusted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let unix_days = era * 146_097 + day_of_era - 719_468;
    Some(unix_days * 86_400 + if end_of_day { 86_399 } else { 0 })
}

fn date_range_clause(
    column: &str,
    from: Option<i64>,
    to: Option<i64>,
) -> (String, Vec<wasi_forge::db::SqlValue>) {
    let mut clauses = Vec::new();
    let mut values = Vec::new();
    if let Some(from) = from {
        clauses.push(format!("{column} >= ?"));
        values.push(wasi_forge::db::SqlValue::from(from));
    }
    if let Some(to) = to {
        clauses.push(format!("{column} <= ?"));
        values.push(wasi_forge::db::SqlValue::from(to));
    }
    if clauses.is_empty() {
        clauses.push("1 = 1".to_owned());
    }
    (clauses.join(" AND "), values)
}

async fn scalar_count(db: &dyn Database, sql: &str) -> Result<usize> {
    let row = db.query_one(sql, &[]).await?;
    let value = row.map_or(Ok(0), |row| row.i64("count"))?;
    Ok(usize::try_from(value).unwrap_or(0))
}

async fn pending_migrations(db: &dyn Database) -> Result<Vec<(String, String)>> {
    let applied = db
        .query("SELECT version FROM forge_migrations", &[])
        .await?
        .iter()
        .filter_map(|row| row.text("version").ok())
        .collect::<BTreeSet<_>>();
    Ok(crate::schema::MIGRATIONS
        .iter()
        .filter(|migration| !applied.contains(migration.version))
        .map(|migration| (migration.version.to_owned(), migration.name.to_owned()))
        .collect())
}

async fn publish_message_counts_changed(state: &AppState, mailbox_id: &str) {
    let _ = state
        .events
        .publish(RealtimeEvent {
            topic: format!("mailbox:{mailbox_id}"),
            event_type: "message.counts".to_owned(),
            payload: serde_json::json!({ "mailbox_id": mailbox_id }),
            timestamp: state.clock.now_unix(),
        })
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
                    wasi_forge::db::SqlValue::from(message_id),
                    wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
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
        return Err(ForgeError::NotFound("message not found".to_owned()));
    };
    match action {
        "read" => {
            state
                .db
                .execute(
                    "UPDATE messages SET is_read = 1 WHERE id = ? AND mailbox_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(message_id),
                        wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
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
                        wasi_forge::db::SqlValue::from(message_id),
                        wasi_forge::db::SqlValue::from(mailbox_id),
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
                        wasi_forge::db::SqlValue::from(action == "star"),
                        wasi_forge::db::SqlValue::from(message_id),
                        wasi_forge::db::SqlValue::from(mailbox_id),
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
                        wasi_forge::db::SqlValue::from(until),
                        wasi_forge::db::SqlValue::from(message_id),
                        wasi_forge::db::SqlValue::from(mailbox_id),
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
                        wasi_forge::db::SqlValue::from(message_id),
                        wasi_forge::db::SqlValue::from(mailbox_id),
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
                        wasi_forge::db::SqlValue::from(message_id),
                        wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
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
                        wasi_forge::db::SqlValue::from(message_id),
                        wasi_forge::db::SqlValue::from(mailbox_id),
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
                        wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
                        wasi_forge::db::SqlValue::from(target_slug),
                    ],
                )
                .await?
                .ok_or_else(|| ForgeError::NotFound("folder not found".to_owned()))?;
            let target_id = target.text("id")?;
            let is_trash = target.opt_text("system_role")?.as_deref() == Some("trash");
            state
                .db
                .execute(
                    "UPDATE messages SET folder_id = ?, trashed_at = ?, snoozed_until = NULL
                     WHERE id = ? AND mailbox_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(target_id),
                        wasi_forge::db::SqlValue::from(is_trash.then_some(state.clock.now_unix())),
                        wasi_forge::db::SqlValue::from(message_id),
                        wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
                    ],
                )
                .await?;
            if matches!(action, "spam" | "not_spam") {
                crate::spam::train_message(
                    state.db.as_ref(),
                    message_id,
                    &mailbox_id,
                    if action == "spam" { "spam" } else { "ham" },
                    state.clock.now_unix(),
                )
                .await?;
            }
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

async fn list_compose_aliases(
    db: &dyn wasi_forge::db::Database,
    sendable_mailboxes: &[crate::repo::MailboxSummary],
) -> Result<Vec<ComposeAlias>> {
    let mailbox_ids: Vec<&str> = sendable_mailboxes
        .iter()
        .map(|mailbox| mailbox.id.as_str())
        .collect();
    if mailbox_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = std::iter::repeat_n("?", mailbox_ids.len())
        .collect::<Vec<_>>()
        .join(", ");
    let params: Vec<wasi_forge::db::SqlValue> = mailbox_ids
        .iter()
        .map(|id| wasi_forge::db::SqlValue::from(*id))
        .collect();
    db.query(
        &format!(
            "SELECT id, mailbox_id, address, display_name
             FROM mailbox_aliases WHERE mailbox_id IN ({placeholders}) ORDER BY address"
        ),
        &params,
    )
    .await?
    .into_iter()
    .map(|row| {
        Ok(ComposeAlias {
            id: row.text("id")?,
            mailbox_id: row.text("mailbox_id")?,
            address: row.text("address")?,
            display_name: row.text("display_name")?,
        })
    })
    .collect()
}

async fn render_mail_view(
    state: &AppState,
    req: &Request,
    path_view: Option<MailView>,
) -> Response {
    let Ok(user) = authenticate(state, req).await else {
        let destination = if req.cookie(MFA_CHALLENGE_COOKIE).is_some() {
            "/"
        } else {
            "/login"
        };
        return Redirect::found(destination).into_response();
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
    let branding = get_workspace_branding(state.db.as_ref()).await.ok();
    let mut page = match list_messages(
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
    let preferences = get_prefs(state.db.as_ref(), &user.id)
        .await
        .unwrap_or_default();
    if preferences.conversation_view {
        collapse_conversation_messages(&mut page.items);
    }
    if !preferences.latest_first {
        page.items.reverse();
    }
    let context = ShellContext {
        user: &user,
        mailboxes: &mailboxes,
        folders: &folders,
        active_mailbox_id: query.mailbox_id.as_deref(),
        active_nav: view_key,
        branding: branding.as_ref(),
        shortcuts_enabled: preferences.shortcuts_enabled,
    };
    Html(render_inbox_page(
        &context,
        view_key,
        &page.items,
        page.total,
        page_num,
        preferences.conversation_view,
        state.clock.now_unix(),
    ))
    .into_response()
}

enum LoginOutcome {
    Authenticated(User, String),
    MfaRequired(User, String),
}

const MFA_CHALLENGE_COOKIE: &str = "wasi_mailer_mfa_challenge";
const MFA_CHALLENGE_TTL_SECS: i64 = 300;
const STEP_UP_TTL_SECS: i64 = 600;

fn passkey_origin_and_rp_id(state: &AppState, req: &Request) -> Result<(String, String)> {
    let origin = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .filter(|origin| {
            state
                .allowed_origins
                .iter()
                .any(|allowed| allowed == origin)
        })
        .ok_or_else(|| ForgeError::Unauthorized("invalid passkey origin".to_owned()))?
        .to_owned();
    let uri = origin
        .parse::<http::Uri>()
        .map_err(|_| ForgeError::Unauthorized("invalid passkey origin".to_owned()))?;
    let rp_id = uri
        .host()
        .filter(|host| !host.is_empty())
        .ok_or_else(|| ForgeError::Unauthorized("invalid passkey origin".to_owned()))?
        .to_owned();
    Ok((origin, rp_id))
}

async fn perform_login(state: &AppState, email: &str, pw: &str) -> Result<LoginOutcome> {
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
        return Err(ForgeError::Unauthorized(
            "invalid email or password".to_owned(),
        ));
    };
    if record.user.disabled {
        return Err(ForgeError::Unauthorized("account disabled".to_owned()));
    }
    let ok = password::verify_password(pw, &record.password_hash)?;
    if !ok {
        return Err(ForgeError::Unauthorized(
            "invalid email or password".to_owned(),
        ));
    }
    let mfa_enabled = state
        .db
        .query_one(
            "SELECT enabled FROM user_mfa WHERE user_id = ?",
            &[wasi_forge::db::SqlValue::from(record.user.id.as_str())],
        )
        .await?
        .is_some_and(|row| row.bool("enabled").unwrap_or(false));
    if mfa_enabled {
        let challenge = password::generate_opaque_token("mfc")?;
        let challenge_id = password::generate_opaque_token("mfaid")?;
        let token_hash = password::hash_token_sha256(&challenge);
        let now = state.clock.now_unix();
        state
            .db
            .execute(
                "INSERT INTO login_mfa_challenges (id, user_id, token_hash, created_at, expires_at, used_at, attempts)
                 VALUES (?, ?, ?, ?, ?, NULL, 0)",
                &[
                    wasi_forge::db::SqlValue::from(challenge_id.as_str()),
                    wasi_forge::db::SqlValue::from(record.user.id.as_str()),
                    wasi_forge::db::SqlValue::from(token_hash.as_str()),
                    wasi_forge::db::SqlValue::from(now),
                    wasi_forge::db::SqlValue::from(now.saturating_add(MFA_CHALLENGE_TTL_SECS)),
                ],
            )
            .await?;
        let cookie = build_session_cookie(
            MFA_CHALLENGE_COOKIE,
            &challenge,
            MFA_CHALLENGE_TTL_SECS,
            state.secure_cookies,
        );
        return Ok(LoginOutcome::MfaRequired(record.user, cookie));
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
    Ok(LoginOutcome::Authenticated(record.user, cookie))
}

async fn complete_mfa_login(state: &AppState, req: &Request, code: &str) -> Result<(User, String)> {
    let challenge = req
        .cookie(MFA_CHALLENGE_COOKIE)
        .ok_or_else(|| ForgeError::Unauthorized("invalid or expired MFA challenge".to_owned()))?;
    let token_hash = password::hash_token_sha256(&challenge);
    let now = state.clock.now_unix();
    let row = state
        .db
        .query_one(
            "SELECT id, user_id, attempts FROM login_mfa_challenges
             WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
            &[
                wasi_forge::db::SqlValue::from(token_hash.as_str()),
                wasi_forge::db::SqlValue::from(now),
            ],
        )
        .await?
        .ok_or_else(|| ForgeError::Unauthorized("invalid or expired MFA challenge".to_owned()))?;
    if row.i64("attempts")? >= 5 {
        return Err(ForgeError::Unauthorized(
            "invalid or expired MFA challenge".to_owned(),
        ));
    }
    let user_id = row.text("user_id")?;
    let valid = verify_mfa_or_recovery(state.db.as_ref(), &user_id, code, now).await?;
    if !valid {
        state
            .db
            .execute(
                "UPDATE login_mfa_challenges SET attempts = attempts + 1 WHERE id = ? AND used_at IS NULL",
                &[wasi_forge::db::SqlValue::from(row.text("id")?)],
            )
            .await?;
        return Err(ForgeError::Unauthorized("invalid MFA code".to_owned()));
    }
    let consumed = state
        .db
        .execute(
            "UPDATE login_mfa_challenges SET used_at = ?
             WHERE id = ? AND used_at IS NULL AND expires_at > ? AND attempts < 5",
            &[
                wasi_forge::db::SqlValue::from(now),
                wasi_forge::db::SqlValue::from(row.text("id")?),
                wasi_forge::db::SqlValue::from(now),
            ],
        )
        .await?;
    if consumed == 0 {
        return Err(ForgeError::Unauthorized(
            "invalid or expired MFA challenge".to_owned(),
        ));
    }
    let user = find_user_by_id(state.db.as_ref(), &user_id)
        .await?
        .ok_or_else(|| ForgeError::Unauthorized("account not found".to_owned()))?;
    let sessions = DbSessionStore::new(state.db.as_ref());
    let issued = sessions
        .create(&user.id, now, DEFAULT_SESSION_TTL_SECS)
        .await?;
    let cookie = build_session_cookie(
        DEFAULT_SESSION_COOKIE,
        &issued.raw_token,
        DEFAULT_SESSION_TTL_SECS,
        state.secure_cookies,
    );
    Ok((user, cookie))
}

async fn require_step_up(state: &AppState, req: &Request, user: &User) -> Result<()> {
    let token = req
        .cookie(DEFAULT_SESSION_COOKIE)
        .ok_or_else(|| ForgeError::Unauthorized("step_up_required".to_owned()))?;
    let session_hash = password::hash_token_sha256(&token);
    let valid = state
        .db
        .query_one(
            "SELECT id FROM auth_step_ups
             WHERE user_id = ? AND session_hash = ? AND expires_at > ?",
            &[
                wasi_forge::db::SqlValue::from(user.id.as_str()),
                wasi_forge::db::SqlValue::from(session_hash.as_str()),
                wasi_forge::db::SqlValue::from(state.clock.now_unix()),
            ],
        )
        .await?
        .is_some();
    if valid {
        Ok(())
    } else {
        Err(ForgeError::Unauthorized("step_up_required".to_owned()))
    }
}

fn requires_step_up(req: &Request) -> bool {
    let path = req.path();
    (req.method() == http::Method::POST
        && matches!(
            path,
            "/api/settings/password"
                | "/api/settings/api-keys"
                | "/api/admin/api-keys"
                | "/api/mfa/totp/disable"
                | "/api/admin/backup/restore"
                | "/api/admin/backups/restore"
        ))
        || (req.method() == http::Method::PUT
            && path.starts_with("/api/admin/domains/")
            && path.ends_with("/providers"))
}

async fn create_auth_account(
    state: &AppState,
    email: &str,
    display_name: &str,
    pw: &str,
    primary_admin: bool,
    create_default_mailbox: bool,
) -> Result<User> {
    let email = email.trim().to_ascii_lowercase();
    let display_name = display_name.trim();
    if !wasi_forge::validation::is_valid_email(&email) {
        return Err(ForgeError::BadRequest(
            "enter a valid email address".to_owned(),
        ));
    }
    if !(2..=80).contains(&display_name.chars().count()) {
        return Err(ForgeError::BadRequest(
            "display name must be between 2 and 80 characters".to_owned(),
        ));
    }
    if pw.len() < MIN_PASSWORD_LEN || pw.len() > 256 {
        return Err(ForgeError::BadRequest(
            "password must be between 12 and 256 characters".to_owned(),
        ));
    }
    if state
        .db
        .query_one(
            "SELECT id FROM users WHERE lower(email) = lower(?)",
            &[wasi_forge::db::SqlValue::from(email.as_str())],
        )
        .await?
        .is_some()
    {
        return Err(ForgeError::Conflict(
            "an account already exists for this email".to_owned(),
        ));
    }
    let domain_id = if create_default_mailbox {
        let domain_name = email
            .rsplit_once('@')
            .map(|(_, domain)| domain)
            .ok_or_else(|| ForgeError::BadRequest("enter a valid email address".to_owned()))?;
        Some(
            if let Some(row) = state
                .db
                .query_one(
                    "SELECT id FROM domains WHERE lower(name) = lower(?)",
                    &[wasi_forge::db::SqlValue::from(domain_name)],
                )
                .await?
            {
                row.text("id")?
            } else {
                let id = password::generate_opaque_token("dom")?;
                state.db.execute(
                    "INSERT INTO domains (id, name, sending_provider, receiving_provider, dns_mode, status, created_at)
                     VALUES (?, ?, 'none', 'none', 'manual', 'pending', ?)",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(domain_name),
                        wasi_forge::db::SqlValue::from(state.clock.now_unix()),
                    ],
                ).await?;
                id
            },
        )
    } else {
        None
    };
    let user_id = password::generate_opaque_token("usr")?;
    let mailbox_id = if create_default_mailbox {
        Some(password::generate_opaque_token("mb")?)
    } else {
        None
    };
    let password_hash = password::hash_password(pw, 10)?;
    let now = state.clock.now_unix();
    let role = if primary_admin { "admin" } else { "member" };
    state.db.execute(
        "INSERT INTO users (id, email, display_name, password_hash, role, disabled, created_at, is_primary)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        &[
            wasi_forge::db::SqlValue::from(user_id.as_str()),
            wasi_forge::db::SqlValue::from(email.as_str()),
            wasi_forge::db::SqlValue::from(display_name),
            wasi_forge::db::SqlValue::from(password_hash.as_str()),
            wasi_forge::db::SqlValue::from(role),
            wasi_forge::db::SqlValue::from(false),
            wasi_forge::db::SqlValue::from(now),
            wasi_forge::db::SqlValue::from(primary_admin),
        ],
    ).await?;
    if let (Some(domain_id), Some(mailbox_id)) = (domain_id.as_deref(), mailbox_id.as_deref()) {
        state
            .db
            .execute(
                "INSERT INTO mailboxes (id, domain_id, address, display_name, is_shared, created_at)
                 VALUES (?, ?, ?, ?, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(mailbox_id),
                    wasi_forge::db::SqlValue::from(domain_id),
                    wasi_forge::db::SqlValue::from(email.as_str()),
                    wasi_forge::db::SqlValue::from(display_name),
                    wasi_forge::db::SqlValue::from(false),
                    wasi_forge::db::SqlValue::from(now),
                ],
            )
            .await?;
        state
            .db
            .execute(
                "INSERT INTO mailbox_members (mailbox_id, user_id, permission, created_at)
                 VALUES (?, ?, 'full_access', ?)",
                &[
                    wasi_forge::db::SqlValue::from(mailbox_id),
                    wasi_forge::db::SqlValue::from(user_id.as_str()),
                    wasi_forge::db::SqlValue::from(now),
                ],
            )
            .await?;
        ensure_system_folders(state.db.as_ref(), mailbox_id).await?;
    }
    let general = load_general(state.db.as_ref()).await?;
    let preferences = crate::prefs::UserPreferences {
        time_zone: Some(general.default_timezone),
        trash_retention_days: general.trash_retention_days,
        onboarding_complete: false,
        ..crate::prefs::UserPreferences::default()
    };
    let prefs_json = serde_json::to_string(&preferences)
        .map_err(|error| ForgeError::Internal(format!("serialize preferences: {error}")))?;
    state
        .db
        .execute(
            "INSERT INTO user_preferences (user_id, prefs_json, updated_at) VALUES (?, ?, ?)",
            &[
                wasi_forge::db::SqlValue::from(user_id.as_str()),
                wasi_forge::db::SqlValue::from(prefs_json.as_str()),
                wasi_forge::db::SqlValue::from(now),
            ],
        )
        .await?;
    Ok(User {
        id: user_id,
        email,
        display_name: display_name.to_owned(),
        role: UserRole::parse(role),
        disabled: false,
        is_primary: primary_admin,
    })
}

async fn first_run_setup_available(state: &AppState) -> Result<bool> {
    let users_table = match state.db.dialect() {
        SqlDialect::Sqlite => {
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'users'"
        }
        SqlDialect::Postgres => {
            "SELECT table_name AS name FROM information_schema.tables
             WHERE table_schema = current_schema() AND table_name = 'users'"
        }
        SqlDialect::Mysql => {
            "SELECT TABLE_NAME AS name FROM information_schema.TABLES
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'users'"
        }
    };
    if state.db.query_one(users_table, &[]).await?.is_none() {
        return Ok(true);
    }
    let row = state
        .db
        .query_one("SELECT COUNT(*) AS count FROM users", &[])
        .await?
        .ok_or_else(|| ForgeError::Internal("users count returned no row".to_owned()))?;
    Ok(row.i64("count")? == 0)
}

async fn claim_first_run_setup(state: &AppState) -> Result<bool> {
    let now = state.clock.now_unix();
    let stale_before = now.saturating_sub(300);
    let token = password::generate_opaque_token("setup_lock")?;
    let sql = match state.db.dialect() {
        wasi_forge::db::SqlDialect::Mysql => {
            "INSERT INTO app_settings (`key`, `value`, updated_at)
             VALUES ('first_run_setup_lock', ?, ?)
             ON DUPLICATE KEY UPDATE
               `value` = IF(updated_at < ?, VALUES(`value`), `value`),
               updated_at = IF(updated_at < ?, VALUES(updated_at), updated_at)"
        }
        wasi_forge::db::SqlDialect::Sqlite | wasi_forge::db::SqlDialect::Postgres => {
            "INSERT INTO app_settings (key, value, updated_at)
             VALUES ('first_run_setup_lock', ?, ?)
             ON CONFLICT (key) DO UPDATE SET
               value = excluded.value, updated_at = excluded.updated_at
             WHERE app_settings.updated_at < ?"
        }
    };
    let params = if state.db.dialect() == wasi_forge::db::SqlDialect::Mysql {
        vec![
            wasi_forge::db::SqlValue::from(token.as_str()),
            wasi_forge::db::SqlValue::from(now),
            wasi_forge::db::SqlValue::from(stale_before),
            wasi_forge::db::SqlValue::from(stale_before),
        ]
    } else {
        vec![
            wasi_forge::db::SqlValue::from(token.as_str()),
            wasi_forge::db::SqlValue::from(now),
            wasi_forge::db::SqlValue::from(stale_before),
        ]
    };
    state.db.execute(sql, &params).await?;
    Ok(state
        .db
        .query_one(
            "SELECT value FROM app_settings WHERE key = 'first_run_setup_lock'",
            &[],
        )
        .await?
        .is_some_and(|row| row.text("value").is_ok_and(|value| value == token)))
}

async fn release_first_run_setup(state: &AppState) {
    let _ = state
        .db
        .execute(
            "DELETE FROM app_settings WHERE key = 'first_run_setup_lock'",
            &[],
        )
        .await;
}

async fn user_needs_onboarding(state: &AppState, user: &User) -> bool {
    crate::prefs::get_prefs(state.db.as_ref(), &user.id)
        .await
        .map(|preferences| !preferences.onboarding_complete)
        .unwrap_or(false)
}

fn valid_timezone(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && (value == "UTC" || value.contains('/'))
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'+' | b'-' | b'/'))
}

async fn claim_invite(state: &AppState, token: &str, email: &str) -> Result<()> {
    let token_hash = password::hash_token_sha256(token.trim());
    let result = state
        .db
        .execute(
            "UPDATE invites SET used_at = ?
             WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?
               AND (email IS NULL OR lower(email) = lower(?))",
            &[
                wasi_forge::db::SqlValue::from(state.clock.now_unix()),
                wasi_forge::db::SqlValue::from(token_hash.as_str()),
                wasi_forge::db::SqlValue::from(state.clock.now_unix()),
                wasi_forge::db::SqlValue::from(email.trim()),
            ],
        )
        .await?;
    if result != 1 {
        return Err(ForgeError::BadRequest(
            "invitation is invalid, expired, or already used".to_owned(),
        ));
    }
    Ok(())
}

async fn send_password_reset(state: &AppState, req: &Request, email: &str) -> Result<()> {
    let Some(account) = state
        .db
        .query_one(
            "SELECT id, email, reset_email FROM users
             WHERE lower(email) = lower(?) AND disabled = FALSE AND deleted_at IS NULL",
            &[wasi_forge::db::SqlValue::from(email)],
        )
        .await?
    else {
        return Ok(());
    };
    let user_id = account.text("id")?;
    let primary_email = account.text("email")?;
    let recipient = account
        .opt_text("reset_email")?
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| primary_email.clone())
        .trim()
        .to_ascii_lowercase();
    let Some((_, sender_domain)) = primary_email.rsplit_once('@') else {
        return Ok(());
    };
    if !wasi_forge::validation::is_valid_email(&recipient) {
        return Ok(());
    }
    let token = password::generate_opaque_token("reset")?;
    let token_hash = password::hash_token_sha256(&token);
    let id = password::generate_opaque_token("rst")?;
    let now = state.clock.now_unix();
    let expires_at = now.saturating_add(30 * 60);
    state
        .db
        .execute(
            "UPDATE password_reset_tokens SET used_at = ?
             WHERE user_id = ? AND used_at IS NULL",
            &[
                wasi_forge::db::SqlValue::from(now),
                wasi_forge::db::SqlValue::from(user_id.as_str()),
            ],
        )
        .await?;
    state
        .db
        .execute(
            "INSERT INTO password_reset_tokens
             (id, user_id, token_hash, created_at, expires_at)
             VALUES (?, ?, ?, ?, ?)",
            &[
                wasi_forge::db::SqlValue::from(id.as_str()),
                wasi_forge::db::SqlValue::from(user_id.as_str()),
                wasi_forge::db::SqlValue::from(token_hash.as_str()),
                wasi_forge::db::SqlValue::from(now),
                wasi_forge::db::SqlValue::from(expires_at),
            ],
        )
        .await?;
    let general = load_general(state.db.as_ref()).await?;
    let url = format!(
        "{}/reset-password?token={token}",
        general.app_url.trim_end_matches('/')
    );
    let from = format!("no-reply@{sender_domain}");
    let message_id = format!(
        "<{}@{sender_domain}>",
        password::generate_opaque_token("resetmail")?
    );
    let raw_mime = Bytes::from(format!(
        "From: {from}\r\nTo: {recipient}\r\nSubject: Reset your WASI Mailer password\r\nMessage-ID: {message_id}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nUse this one-time link to reset your password. It expires in 30 minutes:\r\n\r\n{url}\r\n"
    ));
    audit_request(
        state,
        req,
        Some(&user_id),
        "auth.password_reset.request",
        Some(("user", &user_id)),
        serde_json::json!({}),
    )
    .await;
    if let Err(error) = state
        .transport_resolver
        .send_for_domain(
            sender_domain,
            wasi_forge::mail::OutboundEmail {
                envelope_from: from,
                envelope_to: vec![recipient],
                message_id,
                raw_mime,
            },
        )
        .await
    {
        let _ = state
            .db
            .execute(
                "UPDATE password_reset_tokens SET used_at = ? WHERE id = ?",
                &[
                    wasi_forge::db::SqlValue::from(state.clock.now_unix()),
                    wasi_forge::db::SqlValue::from(id.as_str()),
                ],
            )
            .await;
        return Err(error);
    }
    Ok(())
}

#[derive(Debug, Default, Clone, Copy)]
struct ApiNoStoreMiddleware;

impl Middleware for ApiNoStoreMiddleware {
    fn handle<'a>(&'a self, req: Request, next: Next<'a>) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let is_api = req.path().starts_with("/api/");
            let mut response = next.run(req).await;
            if is_api && !response.headers().contains_key(header::CACHE_CONTROL) {
                append_header(&mut response, header::CACHE_CONTROL, "no-store");
            }
            response
        })
    }
}

fn normalized_mime(content_type: &str) -> String {
    content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn ai_attachment_unreadable_reason(content_type: &str, size_bytes: i64) -> Option<&'static str> {
    let mime = normalized_mime(content_type);
    if mime == "application/x-mailer-blocked" {
        return Some("Blocked by workspace policy");
    }
    let (limit, reason) = match mime.as_str() {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" => {
            (5 * 1024 * 1024, "Images must be 5 MiB or smaller")
        }
        "application/pdf" => (10 * 1024 * 1024, "PDF files must be 10 MiB or smaller"),
        "text/plain" | "text/csv" | "text/markdown" | "text/x-markdown" | "application/json" => {
            (1024 * 1024, "Text files must be 1 MiB or smaller")
        }
        _ => return Some("This file type can't be sent to the assistant"),
    };
    (size_bytes < 0 || size_bytes > limit).then_some(reason)
}

fn ai_chat_attachment_json(row: &wasi_forge::db::Row) -> serde_json::Value {
    let id = row.text("id").unwrap_or_default();
    let kind = row.text("kind").unwrap_or_default();
    let mut value = serde_json::json!({
        "id":id,
        "kind":kind,
        "filename":row.text("filename").unwrap_or_default(),
        "content_type":row.text("content_type").unwrap_or_default(),
        "size_bytes":row.i64("size_bytes").unwrap_or_default(),
        "url":if kind == "quote" { serde_json::Value::Null } else {
            serde_json::Value::String(format!("/api/ai/attachments/{id}"))
        }
    });
    if kind == "quote" {
        let text = row
            .opt_text("text_content")
            .ok()
            .flatten()
            .unwrap_or_default();
        value["excerpt"] = serde_json::Value::String(text.chars().take(200).collect());
    }
    value
}

fn ai_mail_attachment_search_json(row: &wasi_forge::db::Row) -> serde_json::Value {
    let content_type = row.text("content_type").unwrap_or_default();
    let size_bytes = row.i64("size_bytes").unwrap_or_default();
    let reason = ai_attachment_unreadable_reason(&content_type, size_bytes);
    let mut value = serde_json::json!({
        "id":row.text("id").unwrap_or_default(),
        "filename":row.text("filename").unwrap_or_default(),
        "content_type":content_type,
        "size_bytes":size_bytes,
        "message_id":row.text("message_id").unwrap_or_default(),
        "subject":row.text("subject").unwrap_or_default(),
        "sender":row.text("sender_address").unwrap_or_default(),
        "readable":reason.is_none(),
    });
    if let Some(reason) = reason {
        value["reason"] = serde_json::Value::String(reason.to_owned());
    }
    value
}

fn estimate_chat_attachment_tokens(attachment: &crate::agent::ChatAttachment) -> u64 {
    match attachment {
        crate::agent::ChatAttachment::Image { .. } => 1_600,
        crate::agent::ChatAttachment::Pdf { data_base64, .. } => {
            u64::try_from(data_base64.len() / 4).unwrap_or(u64::MAX)
        }
        crate::agent::ChatAttachment::Text { text, .. } => {
            u64::try_from(text.len() / 4).unwrap_or(u64::MAX)
        }
    }
}

fn estimate_resolved_attachment_tokens(attachment: &ResolvedAiChatAttachment) -> u64 {
    match attachment.content_type.as_str() {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" => 1_600,
        "application/pdf" => u64::try_from(attachment.size_bytes.max(0) / 3).unwrap_or(u64::MAX),
        _ => {
            let size = attachment
                .text_content
                .as_ref()
                .map_or_else(|| attachment.size_bytes.max(0) as usize, String::len);
            u64::try_from(size / 4).unwrap_or(u64::MAX)
        }
    }
}

fn local_attachment_context(attachments: &[crate::agent::ChatAttachment]) -> String {
    attachments
        .iter()
        .map(|attachment| match attachment {
            crate::agent::ChatAttachment::Text { label, text } => {
                format!("<attachment name=\"{label}\">\n{text}\n</attachment>")
            }
            crate::agent::ChatAttachment::Pdf { filename, .. } => {
                format!("[Attachment {filename} not supported by this provider]")
            }
            crate::agent::ChatAttachment::Image { media_type, .. } => {
                format!("[Attachment {media_type} not supported by this provider]")
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

async fn cleanup_failed_ai_chat_attachments(
    db: &dyn Database,
    message_id: &str,
) -> wasi_forge::Result<()> {
    db.execute(
        "UPDATE agent_chat_attachments SET message_id = NULL, conversation_id = NULL WHERE message_id = ? AND kind = 'upload'",
        &[SqlValue::from(message_id)],
    )
    .await?;
    db.execute(
        "DELETE FROM agent_chat_attachments WHERE message_id = ? AND kind <> 'upload'",
        &[SqlValue::from(message_id)],
    )
    .await?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum AiChatAttachmentRef {
    Upload {
        id: String,
    },
    MailAttachment {
        id: String,
    },
    Quote {
        text: String,
        #[serde(default)]
        source_message_id: Option<String>,
        #[serde(default)]
        label: Option<String>,
    },
}

struct ResolvedAiChatAttachment {
    id: String,
    kind: &'static str,
    filename: String,
    content_type: String,
    size_bytes: i64,
    storage_key: Option<String>,
    source_attachment_id: Option<String>,
    source_message_id: Option<String>,
    text_content: Option<String>,
}

/// Builds the complete WASI Mailer [`Router`].
pub fn build_router(state: Arc<AppState>) -> Result<Router> {
    let router = Router::new()
        .max_body_bytes_for("/api/ai/uploads", 10 * 1024 * 1024 + 64 * 1024)
        .layer(ApiNoStoreMiddleware)
        .layer(RequestIdMiddleware)
        .layer(SecurityHeadersMiddleware::default())
        .layer(OriginCsrfMiddleware::new(state.allowed_origins.clone()));

    let s = Arc::clone(&state);
    let router = router.get("/health", move |_req| {
        let _ = Arc::clone(&s);
        async { Json(serde_json::json!({ "status": "ok", "service": "wasi-mailer" })) }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/t/:token.gif", move |req| {
        let s = Arc::clone(&s);
        async move {
            const TRACKING_GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
            if let Ok(token) = req.path_params().require("token") {
                let token_hash = hex::encode(sha2::Sha256::digest(token.as_bytes()));
                if let Ok(Some(tracking)) = s
                    .db
                    .query_one(
                        "SELECT message_id FROM message_tracking WHERE token_hash = ?",
                        &[wasi_forge::db::SqlValue::from(token_hash.as_str())],
                    )
                    .await
                    && let Ok(message_id) = tracking.text("message_id")
                    && let Ok(id) = password::generate_opaque_token("open")
                {
                    let user_agent = req
                        .header_str(&header::USER_AGENT)
                        .map(privacy_trimmed_user_agent)
                        .unwrap_or_else(|| "Unknown".to_owned());
                    let _ = s.db.execute(
                        "INSERT INTO message_opens (id, message_id, opened_at, user_agent) VALUES (?, ?, ?, ?)",
                        &[
                            wasi_forge::db::SqlValue::from(id.as_str()),
                            wasi_forge::db::SqlValue::from(message_id.as_str()),
                            wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                            wasi_forge::db::SqlValue::from(user_agent.as_str()),
                        ],
                    ).await;
                }
            }
            let mut response = Binary {
                content_type: "image/gif".to_owned(),
                body: Bytes::from_static(TRACKING_GIF),
                content_disposition: None,
            }
            .into_response();
            append_header(&mut response, header::CACHE_CONTROL, "no-store");
            response
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/register", move |req| {
        let s = Arc::clone(&s);
        async move {
            match first_run_setup_available(&s).await {
                Ok(true) => return Redirect::see_other("/setup").into_response(),
                Ok(false) => {}
                Err(error) => return error.into_response(),
            }
            let general = match load_general(s.db.as_ref()).await {
                Ok(general) => general,
                Err(error) => return error.into_response(),
            };
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let query = req.query::<RegistrationQuery>().unwrap_or_default();
            if general.signup_mode == "closed" {
                let mut response =
                    Html(render_registration_closed_page(branding.as_ref())).into_response();
                *response.status_mut() = StatusCode::NOT_FOUND;
                return response;
            }
            Html(render_register_page(
                None,
                general.signup_mode == "invite",
                query.token.as_deref(),
                branding.as_ref(),
            ))
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/register", move |req| {
        let s = Arc::clone(&s);
        async move {
            let general = match load_general(s.db.as_ref()).await {
                Ok(general) => general,
                Err(error) => return error.into_response(),
            };
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let input: RegistrationPayload = match req.form() {
                Ok(input) => input,
                Err(_) => {
                    let mut response = Html(render_register_page(
                        Some("Check the registration form and try again"),
                        general.signup_mode == "invite",
                        None,
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = StatusCode::BAD_REQUEST;
                    return response;
                }
            };
            if general.signup_mode == "closed" {
                let mut response =
                    Html(render_registration_closed_page(branding.as_ref())).into_response();
                *response.status_mut() = StatusCode::NOT_FOUND;
                return response;
            }
            let email = input.email.trim().to_ascii_lowercase();
            if !wasi_forge::validation::is_valid_email(&email)
                || !(2..=80).contains(&input.display_name.trim().chars().count())
                || input.password.len() < MIN_PASSWORD_LEN
                || input.password.len() > 256
            {
                let mut response = Html(render_register_page(
                    Some("Enter a valid email, a display name, and a password of at least 12 characters"),
                    general.signup_mode == "invite",
                    input.invite_token.as_deref(),
                    branding.as_ref(),
                ))
                .into_response();
                *response.status_mut() = StatusCode::BAD_REQUEST;
                return response;
            }
            match s
                .db
                .query_one(
                    "SELECT id FROM users WHERE lower(email) = lower(?)",
                    &[wasi_forge::db::SqlValue::from(email.as_str())],
                )
                .await
            {
                Ok(Some(_)) => {
                    let mut response = Html(render_register_page(
                        Some("An account already exists for this email"),
                        general.signup_mode == "invite",
                        input.invite_token.as_deref(),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = StatusCode::CONFLICT;
                    return response;
                }
                Ok(None) => {}
                Err(error) => return error.into_response(),
            }
            if general.signup_mode == "invite" {
                let Some(token) = input.invite_token.as_deref() else {
                    let mut response = Html(render_register_page(
                        Some("An invitation token is required"),
                        true,
                        None,
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = StatusCode::BAD_REQUEST;
                    return response;
                };
                if let Err(error) = claim_invite(&s, token, &email).await {
                    let mut response = Html(render_register_page(
                        Some(&error.public_message()),
                        true,
                        Some(token),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = error.status_code();
                    return response;
                }
            }
            match create_auth_account(
                &s,
                &email,
                &input.display_name,
                &input.password,
                false,
                true,
            )
            .await
            {
                Ok(user) => {
                    audit_request(
                        &s,
                        &req,
                        None,
                        "auth.register",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Redirect::see_other("/login").into_response()
                }
                Err(error) => {
                    let mut response = Html(render_register_page(
                        Some(&error.public_message()),
                        general.signup_mode == "invite",
                        input.invite_token.as_deref(),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = error.status_code();
                    response
                }
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/setup", move |_req| {
        let s = Arc::clone(&s);
        async move {
            let available = match first_run_setup_available(&s).await {
                Ok(available) => available,
                Err(error) => return error.into_response(),
            };
            if !available {
                let branding = get_workspace_branding(s.db.as_ref()).await.ok();
                let mut response =
                    Html(render_setup_page(Some("Page not found"), branding.as_ref()))
                        .into_response();
                *response.status_mut() = StatusCode::NOT_FOUND;
                return response;
            }
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let pending = migration_status(s.db.as_ref(), crate::schema::MIGRATIONS)
                .await
                .ok()
                .map(|statuses| {
                    statuses
                        .iter()
                        .filter(|status| status.applied_at.is_none())
                        .count()
                });
            let storage_writable = check_setup_storage(&s).await.is_ok();
            let database_name = match s.db.dialect() {
                SqlDialect::Sqlite => "SQLite",
                SqlDialect::Postgres => "PostgreSQL",
                SqlDialect::Mysql => "MySQL",
            };
            let database_connected =
                s.db.query_one("SELECT 1 AS setup_probe", &[])
                    .await
                    .is_ok_and(|row| row.is_some());
            let database_detail = if database_connected {
                format!("{database_name} answered a test query.")
            } else {
                format!("{database_name} did not answer a test query.")
            };
            Html(render_setup_system_page(
                database_connected,
                &database_detail,
                pending,
                storage_writable,
                !s.secret_is_default,
                branding.as_ref(),
            ))
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/setup/prepare", move |req| {
        let s = Arc::clone(&s);
        async move {
            match first_run_setup_available(&s).await {
                Ok(true) => {}
                Ok(false) => {
                    return ForgeError::NotFound("setup is not available".to_owned())
                        .into_response();
                }
                Err(error) => return error.into_response(),
            }
            if let Err(error) = run_migrations(s.db.as_ref(), crate::schema::MIGRATIONS).await {
                return error.into_response();
            }
            audit_request(
                &s,
                &req,
                None,
                "auth.setup.prepare",
                None,
                serde_json::json!({ "migrations": crate::schema::MIGRATIONS.len() }),
            )
            .await;
            Redirect::see_other("/setup").into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/setup/admin", move |_req| {
        let s = Arc::clone(&s);
        async move {
            let available = match first_run_setup_available(&s).await {
                Ok(available) => available,
                Err(error) => return error.into_response(),
            };
            if !available {
                return ForgeError::NotFound("setup is not available".to_owned()).into_response();
            }
            match setup_system_ready(&s).await {
                Ok(true) => {}
                Ok(false) => return Redirect::see_other("/setup").into_response(),
                Err(error) => return error.into_response(),
            }
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            Html(render_setup_page(None, branding.as_ref())).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/setup", move |req| {
        let s = Arc::clone(&s);
        async move {
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let available = match first_run_setup_available(&s).await {
                Ok(available) => available,
                Err(error) => return error.into_response(),
            };
            if !available {
                let mut response =
                    Html(render_setup_page(Some("Page not found"), branding.as_ref()))
                        .into_response();
                *response.status_mut() = StatusCode::NOT_FOUND;
                return response;
            }
            match setup_system_ready(&s).await {
                Ok(true) => {}
                Ok(false) => return Redirect::see_other("/setup").into_response(),
                Err(error) => return error.into_response(),
            }
            let claimed = match claim_first_run_setup(&s).await {
                Ok(claimed) => claimed,
                Err(error) => return error.into_response(),
            };
            if !claimed {
                let mut response =
                    Html(render_setup_page(Some("Page not found"), branding.as_ref()))
                        .into_response();
                *response.status_mut() = StatusCode::NOT_FOUND;
                return response;
            }
            let input: RegistrationPayload = match req.form() {
                Ok(input) => input,
                Err(_) => {
                    release_first_run_setup(&s).await;
                    let mut response = Html(render_setup_page(
                        Some("Check the setup form and try again"),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = StatusCode::BAD_REQUEST;
                    return response;
                }
            };
            let still_available = match first_run_setup_available(&s).await {
                Ok(available) => available,
                Err(error) => {
                    release_first_run_setup(&s).await;
                    return error.into_response();
                }
            };
            if !still_available {
                release_first_run_setup(&s).await;
                let mut response =
                    Html(render_setup_page(Some("Page not found"), branding.as_ref()))
                        .into_response();
                *response.status_mut() = StatusCode::NOT_FOUND;
                return response;
            }
            match create_auth_account(
                &s,
                &input.email,
                &input.display_name,
                &input.password,
                true,
                false,
            )
            .await
            {
                Ok(user) => {
                    release_first_run_setup(&s).await;
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "auth.setup.complete",
                        Some(("user", &user.id)),
                        serde_json::json!({ "primary_admin": true }),
                    )
                    .await;
                    let sessions = DbSessionStore::new(s.db.as_ref());
                    let issued = match sessions
                        .create(&user.id, s.clock.now_unix(), DEFAULT_SESSION_TTL_SECS)
                        .await
                    {
                        Ok(issued) => issued,
                        Err(error) => return error.into_response(),
                    };
                    let cookie = build_session_cookie(
                        DEFAULT_SESSION_COOKIE,
                        &issued.raw_token,
                        DEFAULT_SESSION_TTL_SECS,
                        s.secure_cookies,
                    );
                    let mut response = Redirect::see_other("/setup/domain").into_response();
                    append_header(&mut response, header::SET_COOKIE, &cookie);
                    response
                }
                Err(error) => {
                    release_first_run_setup(&s).await;
                    let mut response = Html(render_setup_page_with_values(
                        Some(&error.public_message()),
                        &input.display_name,
                        &input.email,
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = error.status_code();
                    response
                }
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/setup/domain", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            match first_domain_setup_available(&s).await {
                Ok(true) => {}
                Ok(false) => return Redirect::see_other("/inbox").into_response(),
                Err(error) => return error.into_response(),
            }
            let local_part = actor.email.split_once('@').map_or("", |(local, _)| local);
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            Html(render_setup_domain_page(
                "",
                local_part,
                &actor.display_name,
                None,
                branding.as_ref(),
            ))
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router =
        router.post("/setup/domain", move |req| {
            let s = Arc::clone(&s);
            async move {
                let actor = match authenticate_admin(&s, &req).await {
                    Ok(actor) => actor,
                    Err(error) => return error.into_response(),
                };
                match first_domain_setup_available(&s).await {
                    Ok(true) => {}
                    Ok(false) => return Redirect::see_other("/inbox").into_response(),
                    Err(error) => return error.into_response(),
                }
                let branding = get_workspace_branding(s.db.as_ref()).await.ok();
                let input: SetupDomainPayload = match req.form() {
                    Ok(input) => input,
                    Err(_) => {
                        let mut response = Html(render_setup_domain_page(
                            "",
                            "",
                            &actor.display_name,
                            Some("Check the domain and mailbox details and try again"),
                            branding.as_ref(),
                        ))
                        .into_response();
                        *response.status_mut() = StatusCode::BAD_REQUEST;
                        return response;
                    }
                };
                let hostname = input.hostname.trim();
                let local_part = input.local_part.trim().to_ascii_lowercase();
                let display_name = input.display_name.trim();
                let domain_name = validate_domain_name(hostname).ok();
                let mut validation_error = None;
                if domain_name.is_none() {
                    validation_error = Some("Enter a valid domain name");
                } else if local_part.is_empty()
                    || local_part.len() > 64
                    || !local_part.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+')
                    })
                {
                    validation_error = Some(
                        "Use letters, numbers, dots, plus, underscore, or hyphen for the mailbox",
                    );
                } else if !(2..=80).contains(&display_name.chars().count()) {
                    validation_error = Some("Display name must be between 2 and 80 characters");
                }
                if let Some(error) = validation_error {
                    let mut response = Html(render_setup_domain_page(
                        hostname,
                        &local_part,
                        display_name,
                        Some(error),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = StatusCode::BAD_REQUEST;
                    return response;
                }

                let Some(domain_name) = domain_name else {
                    return ForgeError::BadRequest("invalid domain name".to_owned())
                        .into_response();
                };
                let address = format!("{local_part}@{domain_name}");
                if !wasi_forge::validation::is_valid_email(&address) {
                    let mut response = Html(render_setup_domain_page(
                        hostname,
                        &local_part,
                        display_name,
                        Some("Enter a valid mailbox address"),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = StatusCode::BAD_REQUEST;
                    return response;
                }
                match s
                    .db
                    .query_one(
                        "SELECT id FROM mailboxes WHERE lower(address) = ?
                     UNION ALL SELECT id FROM mailbox_aliases WHERE lower(address) = ? LIMIT 1",
                        &[
                            wasi_forge::db::SqlValue::from(address.as_str()),
                            wasi_forge::db::SqlValue::from(address.as_str()),
                        ],
                    )
                    .await
                {
                    Ok(Some(_)) => {
                        let mut response = Html(render_setup_domain_page(
                            hostname,
                            &local_part,
                            display_name,
                            Some("That mailbox address is already in use"),
                            branding.as_ref(),
                        ))
                        .into_response();
                        *response.status_mut() = StatusCode::CONFLICT;
                        return response;
                    }
                    Ok(None) => {}
                    Err(error) => return error.into_response(),
                }
                let domain = match create_domain_record(&s, &domain_name, "manual").await {
                    Ok(domain) => domain,
                    Err(error) => {
                        let message = match &error {
                            ForgeError::Conflict(_) => "This domain is already in use",
                            ForgeError::BadRequest(_) => "Enter a valid domain name",
                            _ => "The domain could not be created. Try again.",
                        };
                        let mut response = Html(render_setup_domain_page(
                            hostname,
                            &local_part,
                            display_name,
                            Some(message),
                            branding.as_ref(),
                        ))
                        .into_response();
                        *response.status_mut() = error.status_code();
                        return response;
                    }
                };
                let mailbox_id =
                    match create_mailbox_record(&s, &domain.id, &address, display_name, &actor.id)
                        .await
                    {
                        Ok(id) => id,
                        Err(error) => {
                            let _ =
                                s.db.execute(
                                    "DELETE FROM mailboxes WHERE domain_id = ?",
                                    &[wasi_forge::db::SqlValue::from(domain.id.as_str())],
                                )
                                .await;
                            let _ =
                                s.db.execute(
                                    "DELETE FROM domains WHERE id = ?",
                                    &[wasi_forge::db::SqlValue::from(domain.id.as_str())],
                                )
                                .await;
                            return error.into_response();
                        }
                    };
                audit_request(
                    &s,
                    &req,
                    Some(&actor.id),
                    "auth.setup.domain",
                    Some(("domain", &domain.id)),
                    serde_json::json!({
                        "mailbox_id": mailbox_id,
                        "address": address,
                        "sending_provider": "none",
                        "receiving_provider": "none"
                    }),
                )
                .await;
                Redirect::see_other("/inbox").into_response()
            }
        })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/invites", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            match s
                .db
                .query(
                    "SELECT id, email, created_at, expires_at
                     FROM invites WHERE used_at IS NULL ORDER BY created_at DESC",
                    &[],
                )
                .await
            {
                Ok(rows) => {
                    let invites = rows
                        .iter()
                        .map(|row| {
                            serde_json::json!({
                                "id": row.text("id").unwrap_or_default(),
                                "email": row.opt_text("email").unwrap_or(None),
                                "created_at": row.i64("created_at").unwrap_or_default(),
                                "expires_at": row.i64("expires_at").unwrap_or_default(),
                            })
                        })
                        .collect::<Vec<_>>();
                    Json(serde_json::json!({ "invites": invites })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/invites/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .execute(
                    "DELETE FROM invites WHERE id = ? AND used_at IS NULL",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(0) => ForgeError::NotFound("invite not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "admin.invite.revoke",
                        Some(("invite", &id)),
                        serde_json::json!({}),
                    )
                    .await;
                    StatusCode::NO_CONTENT.into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/admin/invites", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let input: InvitePayload = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let email = input
                .email
                .map(|email| email.trim().to_ascii_lowercase())
                .filter(|email| !email.is_empty());
            if email
                .as_deref()
                .is_some_and(|email| !wasi_forge::validation::is_valid_email(email))
            {
                return ForgeError::BadRequest("invite email is invalid".to_owned()).into_response();
            }
            let expires_in_days = input.expires_in_days.unwrap_or(7);
            if !(1..=30).contains(&expires_in_days) {
                return ForgeError::BadRequest("invite expiration must be 1–30 days".to_owned())
                    .into_response();
            }
            let token = match password::generate_opaque_token("invite") {
                Ok(token) => token,
                Err(error) => return error.into_response(),
            };
            let token_hash = password::hash_token_sha256(&token);
            let id = match password::generate_opaque_token("inv") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let now = s.clock.now_unix();
            let expires_at = now.saturating_add(expires_in_days.saturating_mul(86_400));
            match s.db.execute(
                "INSERT INTO invites (id, token_hash, email, created_by, created_at, expires_at)
                 VALUES (?, ?, ?, ?, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(token_hash.as_str()),
                    wasi_forge::db::SqlValue::from(email.as_deref()),
                    wasi_forge::db::SqlValue::from(actor.id.as_str()),
                    wasi_forge::db::SqlValue::from(now),
                    wasi_forge::db::SqlValue::from(expires_at),
                ],
            ).await {
                Ok(_) => {
                    audit_request(
                        &s, &req, Some(&actor.id), "admin.invite.create",
                        Some(("invite", &id)), serde_json::json!({ "email_restricted": email.is_some(), "expires_at": expires_at }),
                    ).await;
                    let mut response = Json(serde_json::json!({ "id": id, "token": token, "expires_at": expires_at })).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/onboarding", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(_) => return Redirect::found("/login").into_response(),
            };
            if !user_needs_onboarding(&s, &user).await {
                return Redirect::found("/inbox").into_response();
            }
            let preferences = crate::prefs::get_prefs(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            Html(render_onboarding_page(
                &user.display_name,
                preferences.time_zone.as_deref().unwrap_or("UTC"),
                &preferences.theme,
                None,
                branding.as_ref(),
            ))
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/onboarding", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(_) => return Redirect::found("/login").into_response(),
            };
            let input: OnboardingPayload = match req.form() {
                Ok(input) => input,
                Err(_) => {
                    return settings_validation_response("onboarding", "invalid form");
                }
            };
            let name = input.display_name.trim();
            if !(2..=80).contains(&name.chars().count())
                || !valid_timezone(input.time_zone.trim())
                || !matches!(input.theme.as_str(), "system" | "light" | "dark")
            {
                let branding = get_workspace_branding(s.db.as_ref()).await.ok();
                let mut response = Html(render_onboarding_page(
                    name,
                    input.time_zone.trim(),
                    &input.theme,
                    Some("Choose a valid display name, time zone, and theme"),
                    branding.as_ref(),
                ))
                .into_response();
                *response.status_mut() = StatusCode::BAD_REQUEST;
                return response;
            }
            if let Err(error) =
                s.db.execute(
                    "UPDATE users SET display_name = ? WHERE id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(name),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            if let Err(error) = crate::prefs::put_prefs(
                s.db.as_ref(),
                &user.id,
                serde_json::json!({
                    "theme": input.theme,
                    "time_zone": input.time_zone.trim(),
                    "onboarding_complete": true
                }),
                s.clock.now_unix(),
            )
            .await
            {
                return error.into_response();
            }
            audit_request(
                &s,
                &req,
                Some(&user.id),
                "auth.onboarding.complete",
                Some(("user", &user.id)),
                serde_json::json!({ "theme": input.theme, "time_zone": input.time_zone }),
            )
            .await;
            Redirect::see_other("/inbox").into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/forgot-password", move |req| {
        let s = Arc::clone(&s);
        async move {
            let query = req.query::<ForgotPasswordQuery>().unwrap_or_default();
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            Html(render_forgot_password_page(
                query.sent.as_deref() == Some("1"),
                None,
                branding.as_ref(),
            ))
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/forgot-password", move |req| {
        let s = Arc::clone(&s);
        async move {
            let email = req
                .form::<ForgotPasswordPayload>()
                .map(|payload| payload.email.trim().to_ascii_lowercase())
                .unwrap_or_default();
            let ip = request_ip(&req).unwrap_or("unknown");
            let rate_result = enforce_rate_limit(
                s.rate_limiter.as_ref(),
                &format!("password-reset:ip:{ip}"),
                20,
                3600,
                s.clock.now_unix(),
            )
            .await
            .err();
            let rate_result = if let Some(error) = rate_result {
                Some(error)
            } else {
                enforce_rate_limit(
                    s.rate_limiter.as_ref(),
                    &format!("password-reset:email:{email}"),
                    5,
                    900,
                    s.clock.now_unix(),
                )
                .await
                .err()
            };
            if let Some(error) = rate_result {
                let branding = get_workspace_branding(s.db.as_ref()).await.ok();
                let mut response = Html(render_forgot_password_page(true, None, branding.as_ref()))
                    .into_response();
                *response.status_mut() = error.status_code();
                return response;
            }
            if wasi_forge::validation::is_valid_email(&email) {
                let _ = send_password_reset(&s, &req, &email).await;
            }
            Redirect::see_other("/forgot-password?sent=1").into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/reset-password", move |req| {
        let s = Arc::clone(&s);
        async move {
            let query = req.query::<ResetPasswordQuery>().unwrap_or_default();
            let token = query.token.unwrap_or_default();
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let valid = if token.is_empty() {
                false
            } else {
                let token_hash = password::hash_token_sha256(&token);
                s.db.query_one(
                    "SELECT id FROM password_reset_tokens
                     WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
                    &[
                        wasi_forge::db::SqlValue::from(token_hash.as_str()),
                        wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                    ],
                )
                .await
                .is_ok_and(|row| row.is_some())
            };
            if !valid {
                let mut response = Html(render_reset_password_page(
                    &token,
                    Some("This reset link is invalid, expired, or already used"),
                    branding.as_ref(),
                ))
                .into_response();
                *response.status_mut() = StatusCode::BAD_REQUEST;
                return response;
            }
            Html(render_reset_password_page(&token, None, branding.as_ref())).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/reset-password", move |req| {
        let s = Arc::clone(&s);
        async move {
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let input: ResetPasswordPayload = match req.form() {
                Ok(input) => input,
                Err(_) => {
                    let mut response = Html(render_reset_password_page(
                        "",
                        Some("Check the reset form and try again"),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = StatusCode::BAD_REQUEST;
                    return response;
                }
            };
            if input.password.len() < MIN_PASSWORD_LEN
                || input.password.len() > 256
                || input.password != input.confirm_password
            {
                let mut response = Html(render_reset_password_page(
                    &input.token,
                    Some("Passwords must match and contain at least 12 characters"),
                    branding.as_ref(),
                ))
                .into_response();
                *response.status_mut() = StatusCode::BAD_REQUEST;
                return response;
            }
            let ip = request_ip(&req).unwrap_or("unknown");
            let token_hash = password::hash_token_sha256(&input.token);
            let rate_error = enforce_rate_limit(
                s.rate_limiter.as_ref(),
                &format!("password-reset-token:{token_hash}"),
                10,
                900,
                s.clock.now_unix(),
            )
            .await
            .err();
            let rate_error = if let Some(error) = rate_error {
                Some(error)
            } else {
                enforce_rate_limit(
                    s.rate_limiter.as_ref(),
                    &format!("password-reset-attempt:ip:{ip}"),
                    20,
                    900,
                    s.clock.now_unix(),
                )
                .await
                .err()
            };
            if let Some(error) = rate_error {
                let mut response = Html(render_reset_password_page(
                    &input.token,
                    Some(&error.public_message()),
                    branding.as_ref(),
                ))
                .into_response();
                *response.status_mut() = error.status_code();
                return response;
            }
            let now = s.clock.now_unix();
            let token_row = match s
                .db
                .query_one(
                    "SELECT id, user_id FROM password_reset_tokens
                 WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
                    &[
                        wasi_forge::db::SqlValue::from(token_hash.as_str()),
                        wasi_forge::db::SqlValue::from(now),
                    ],
                )
                .await
            {
                Ok(Some(row)) => row,
                Ok(None) => {
                    let mut response = Html(render_reset_password_page(
                        &input.token,
                        Some("This reset link is invalid, expired, or already used"),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = StatusCode::BAD_REQUEST;
                    return response;
                }
                Err(error) => return error.into_response(),
            };
            let token_id = match token_row.text("id") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let user_id = match token_row.text("user_id") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let password_hash = match password::hash_password(&input.password, 10) {
                Ok(hash) => hash,
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .execute(
                    "UPDATE password_reset_tokens SET used_at = ?
                 WHERE id = ? AND used_at IS NULL AND expires_at > ?",
                    &[
                        wasi_forge::db::SqlValue::from(now),
                        wasi_forge::db::SqlValue::from(token_id.as_str()),
                        wasi_forge::db::SqlValue::from(now),
                    ],
                )
                .await
            {
                Ok(1) => {}
                Ok(_) => {
                    let mut response = Html(render_reset_password_page(
                        &input.token,
                        Some("This reset link is invalid, expired, or already used"),
                        branding.as_ref(),
                    ))
                    .into_response();
                    *response.status_mut() = StatusCode::BAD_REQUEST;
                    return response;
                }
                Err(error) => return error.into_response(),
            }
            if let Err(error) =
                s.db.execute(
                    "UPDATE users SET password_hash = ? WHERE id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(password_hash.as_str()),
                        wasi_forge::db::SqlValue::from(user_id.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            if let Err(error) =
                s.db.execute(
                    "DELETE FROM sessions WHERE user_id = ?",
                    &[wasi_forge::db::SqlValue::from(user_id.as_str())],
                )
                .await
            {
                return error.into_response();
            }
            let _ =
                s.db.execute(
                    "UPDATE password_reset_tokens SET used_at = ?
                 WHERE user_id = ? AND used_at IS NULL",
                    &[
                        wasi_forge::db::SqlValue::from(now),
                        wasi_forge::db::SqlValue::from(user_id.as_str()),
                    ],
                )
                .await;
            audit_request(
                &s,
                &req,
                Some(&user_id),
                "auth.password_reset.complete",
                Some(("user", &user_id)),
                serde_json::json!({}),
            )
            .await;
            Redirect::see_other("/login?reset=1").into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/inbound/resend", move |req| {
        let s = Arc::clone(&s);
        async move {
            match handle_resend_inbound(&s, &req).await {
                Ok(response) => response,
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/inbound/ses", move |req| {
        let s = Arc::clone(&s);
        async move {
            match handle_ses_inbound(&s, &req).await {
                Ok(response) => response,
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/inbound", move |req| {
        let s = Arc::clone(&s);
        async move {
            match handle_relay_inbound(&s, &req).await {
                Ok(response) => response,
                Err(error) => error.into_response(),
            }
        }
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
                Ok(LoginOutcome::Authenticated(user, cookie)) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "auth.login.success",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    let next_path = if user_needs_onboarding(&s, &user).await {
                        "/onboarding"
                    } else {
                        "/inbox"
                    };
                    let mut resp =
                        Json(serde_json::json!({ "user": user, "next_path": next_path }))
                            .into_response();
                    append_header(&mut resp, header::SET_COOKIE, &cookie);
                    resp
                }
                Ok(LoginOutcome::MfaRequired(user, cookie)) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "auth.login.mfa_required",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    let mut resp = Json(serde_json::json!({
                        "mfa_required": true,
                        "next_path": "/login/mfa"
                    }))
                    .into_response();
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

    let s = Arc::clone(&state);
    let router = router.post("/api/auth/passkey/challenge", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct PasskeyChallengeRequest {
                #[serde(default)]
                email: Option<String>,
            }
            let body: PasskeyChallengeRequest = match req.json() {
                Ok(body) => body,
                Err(error) => return error.into_response(),
            };
            let (user_id, purpose) = if let Some(token) = req.cookie(MFA_CHALLENGE_COOKIE) {
                let token_hash = password::hash_token_sha256(&token);
                match s
                    .db
                    .query_one(
                        "SELECT user_id FROM login_mfa_challenges
                         WHERE token_hash = ? AND used_at IS NULL AND expires_at > ? AND attempts < 5",
                        &[
                            wasi_forge::db::SqlValue::from(token_hash.as_str()),
                            wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                        ],
                    )
                    .await
                {
                    Ok(Some(row)) => match row.text("user_id") {
                        Ok(user_id) => (user_id, "mfa_assertion"),
                        Err(error) => return error.into_response(),
                    },
                    Ok(None) => {
                        return ForgeError::Unauthorized("passkey sign-in unavailable".to_owned())
                            .into_response();
                    }
                    Err(error) => return error.into_response(),
                }
            } else {
                let Some(email) = body.email.as_deref().map(str::trim).filter(|v| !v.is_empty())
                else {
                    return ForgeError::Unauthorized("passkey sign-in unavailable".to_owned())
                        .into_response();
                };
                let email_key = email.to_ascii_lowercase();
                if enforce_rate_limit(
                    s.rate_limiter.as_ref(),
                    &format!("login:{email_key}"),
                    10,
                    60,
                    s.clock.now_unix(),
                )
                .await
                .is_err()
                {
                    return ForgeError::Unauthorized("passkey sign-in unavailable".to_owned())
                        .into_response();
                }
                match find_user_for_login(s.db.as_ref(), email).await {
                    Ok(Some(record)) if !record.user.disabled => {
                        (record.user.id, "login_assertion")
                    }
                    _ => {
                        return ForgeError::Unauthorized("passkey sign-in unavailable".to_owned())
                            .into_response();
                    }
                }
            };
            let credentials = match list_passkeys(s.db.as_ref(), &user_id).await {
                Ok(credentials) if !credentials.is_empty() => credentials,
                _ => {
                    return ForgeError::Unauthorized("passkey sign-in unavailable".to_owned())
                        .into_response();
                }
            };
            match issue_passkey_challenge(
                s.db.as_ref(),
                &user_id,
                purpose,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(challenge) => Json(serde_json::json!({
                    "challenge": challenge.challenge,
                    "credentials": credentials.into_iter().map(|credential| credential.credential_id).collect::<Vec<_>>()
                }))
                .into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/auth/passkey/verify", move |req| {
        let s = Arc::clone(&s);
        async move {
            let input: PasskeyAssertionInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let (origin, rp_id) = match passkey_origin_and_rp_id(&s, &req) {
                Ok(origin) => origin,
                Err(error) => return error.into_response(),
            };
            let assertion = match verify_passkey_assertion(
                s.db.as_ref(),
                &input,
                &origin,
                &rp_id,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(assertion) => assertion,
                Err(error) => {
                    if let Some(token) = req.cookie(MFA_CHALLENGE_COOKIE) {
                        let token_hash = password::hash_token_sha256(&token);
                        let _ =
                            s.db.execute(
                                "UPDATE login_mfa_challenges SET attempts = attempts + 1
                                 WHERE token_hash = ? AND used_at IS NULL AND attempts < 5",
                                &[wasi_forge::db::SqlValue::from(token_hash.as_str())],
                            )
                            .await;
                    }
                    return error.into_response();
                }
            };
            if assertion.purpose == "mfa_assertion" {
                let Some(token) = req.cookie(MFA_CHALLENGE_COOKIE) else {
                    return ForgeError::Unauthorized("invalid or expired MFA challenge".to_owned())
                        .into_response();
                };
                let token_hash = password::hash_token_sha256(&token);
                let challenge = match s
                    .db
                    .query_one(
                        "SELECT id FROM login_mfa_challenges
                         WHERE token_hash = ? AND user_id = ? AND used_at IS NULL
                           AND expires_at > ? AND attempts < 5",
                        &[
                            wasi_forge::db::SqlValue::from(token_hash.as_str()),
                            wasi_forge::db::SqlValue::from(assertion.user_id.as_str()),
                            wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                        ],
                    )
                    .await
                {
                    Ok(Some(challenge)) => challenge,
                    Ok(None) => {
                        return ForgeError::Unauthorized(
                            "invalid or expired MFA challenge".to_owned(),
                        )
                        .into_response();
                    }
                    Err(error) => return error.into_response(),
                };
                let challenge_id = match challenge.text("id") {
                    Ok(id) => id,
                    Err(error) => return error.into_response(),
                };
                match s
                    .db
                    .execute(
                        "UPDATE login_mfa_challenges SET used_at = ?
                         WHERE id = ? AND used_at IS NULL AND expires_at > ? AND attempts < 5",
                        &[
                            wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                            wasi_forge::db::SqlValue::from(challenge_id.as_str()),
                            wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                        ],
                    )
                    .await
                {
                    Ok(1) => {}
                    Ok(_) => {
                        return ForgeError::Unauthorized(
                            "invalid or expired MFA challenge".to_owned(),
                        )
                        .into_response();
                    }
                    Err(error) => return error.into_response(),
                }
            }
            let user = match find_user_by_id(s.db.as_ref(), &assertion.user_id).await {
                Ok(Some(user)) if !user.disabled => user,
                Ok(_) => {
                    return ForgeError::Unauthorized("passkey sign-in unavailable".to_owned())
                        .into_response();
                }
                Err(error) => return error.into_response(),
            };
            let issued = match DbSessionStore::new(s.db.as_ref())
                .create(&user.id, s.clock.now_unix(), DEFAULT_SESSION_TTL_SECS)
                .await
            {
                Ok(issued) => issued,
                Err(error) => return error.into_response(),
            };
            let cookie = build_session_cookie(
                DEFAULT_SESSION_COOKIE,
                &issued.raw_token,
                DEFAULT_SESSION_TTL_SECS,
                s.secure_cookies,
            );
            let next_path = if user_needs_onboarding(&s, &user).await {
                "/onboarding"
            } else {
                "/inbox"
            };
            let mut response = Json(serde_json::json!({
                "user": user,
                "next_path": next_path
            }))
            .into_response();
            append_header(&mut response, header::SET_COOKIE, &cookie);
            if assertion.purpose == "mfa_assertion" {
                append_header(
                    &mut response,
                    header::SET_COOKIE,
                    &clear_session_cookie(MFA_CHALLENGE_COOKIE, s.secure_cookies),
                );
            }
            response
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/auth/mfa/verify", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct MfaCode {
                code: String,
            }
            let body: MfaCode = match req.json() {
                Ok(body) => body,
                Err(error) => return error.into_response(),
            };
            match complete_mfa_login(&s, &req, &body.code).await {
                Ok((user, cookie)) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "auth.login.mfa_success",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    let next_path = if user_needs_onboarding(&s, &user).await {
                        "/onboarding"
                    } else {
                        "/inbox"
                    };
                    let mut response = Json(serde_json::json!({
                        "user": user,
                        "next_path": next_path
                    }))
                    .into_response();
                    append_header(&mut response, header::SET_COOKIE, &cookie);
                    append_header(
                        &mut response,
                        header::SET_COOKIE,
                        &clear_session_cookie(MFA_CHALLENGE_COOKIE, s.secure_cookies),
                    );
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/auth/step-up", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct StepUpInput {
                password: String,
                #[serde(default)]
                code: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let Some(session_token) = req.cookie(DEFAULT_SESSION_COOKIE) else {
                return ForgeError::Unauthorized("step_up_required".to_owned()).into_response();
            };
            let input: StepUpInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let Some(row) = (match s
                .db
                .query_one(
                    "SELECT password_hash FROM users WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(row) => row,
                Err(error) => return error.into_response(),
            }) else {
                return ForgeError::Unauthorized("invalid credentials".to_owned()).into_response();
            };
            let password_hash = match row.text("password_hash") {
                Ok(hash) => hash,
                Err(error) => return error.into_response(),
            };
            if !password::verify_password(&input.password, &password_hash).unwrap_or(false) {
                return ForgeError::Unauthorized("invalid credentials".to_owned()).into_response();
            }
            let mfa_enabled = match s
                .db
                .query_one(
                    "SELECT enabled FROM user_mfa WHERE user_id = ?",
                    &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(row) => row.is_some_and(|row| row.bool("enabled").unwrap_or(false)),
                Err(error) => return error.into_response(),
            };
            if mfa_enabled {
                let Some(code) = input.code.as_deref() else {
                    return ForgeError::Unauthorized("additional verification required".to_owned())
                        .into_response();
                };
                match verify_mfa_or_recovery(s.db.as_ref(), &user.id, code, s.clock.now_unix())
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => {
                        return ForgeError::Unauthorized("invalid verification code".to_owned())
                            .into_response();
                    }
                    Err(error) => return error.into_response(),
                }
            }
            let session_hash = password::hash_token_sha256(&session_token);
            let now = s.clock.now_unix();
            let id = match password::generate_opaque_token("stepup") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            if let Err(error) =
                s.db.execute(
                    "DELETE FROM auth_step_ups WHERE user_id = ? AND session_hash = ?",
                    &[
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                        wasi_forge::db::SqlValue::from(session_hash.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            match s
                .db
                .execute(
                    "INSERT INTO auth_step_ups (id, user_id, session_hash, verified_at, expires_at)
                     VALUES (?, ?, ?, ?, ?)",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                        wasi_forge::db::SqlValue::from(session_hash.as_str()),
                        wasi_forge::db::SqlValue::from(now),
                        wasi_forge::db::SqlValue::from(now.saturating_add(STEP_UP_TTL_SECS)),
                    ],
                )
                .await
            {
                Ok(_) => Json(serde_json::json!({ "expires_at": now + STEP_UP_TTL_SECS }))
                    .into_response(),
                Err(error) => error.into_response(),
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

    // GET/PUT /api/settings/profile
    let s = Arc::clone(&state);
    let router =
        router.get("/api/settings/profile", move |req| {
            let s = Arc::clone(&s);
            async move {
                let user = match authenticate(&s, &req).await {
                    Ok(user) => user,
                    Err(error) => return error.into_response(),
                };
                match s.db.query_one(
                "SELECT display_name, email, reset_email, avatar_key FROM users WHERE id = ?",
                &[wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(Some(row)) => Json(serde_json::json!({
                    "display_name": row.opt_text("display_name").ok().flatten(),
                    "email": row.opt_text("email").ok().flatten(),
                    "reset_email": row.opt_text("reset_email").ok().flatten(),
                    "avatar_key": row.opt_text("avatar_key").ok().flatten()
                })).into_response(),
                Ok(None) => ForgeError::NotFound("profile not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
            }
        })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/settings/profile", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct ProfileInput {
                display_name: String,
                #[serde(default)]
                reset_email: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: ProfileInput = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("profile", "invalid JSON payload"),
            };
            let display_name = input.display_name.trim();
            if !(2..=80).contains(&display_name.chars().count()) {
                return settings_validation_response("display_name", "must be between 2 and 80 characters");
            }
            let reset_email = input.reset_email.map(|email| email.trim().to_ascii_lowercase()).filter(|email| !email.is_empty());
            if reset_email.as_deref().is_some_and(|email| !wasi_forge::validation::is_valid_email(email)) {
                return settings_validation_response("reset_email", "must be a valid email address");
            }
            match s.db.execute(
                "UPDATE users SET display_name = ?, reset_email = ? WHERE id = ?",
                &[
                    wasi_forge::db::SqlValue::from(display_name),
                    wasi_forge::db::SqlValue::from(reset_email.clone()),
                    wasi_forge::db::SqlValue::from(user.id.as_str()),
                ],
            ).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.profile.update", Some(("user", &user.id)), serde_json::json!({})).await;
                    Json(serde_json::json!({ "display_name": display_name, "reset_email": reset_email })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    // POST/DELETE /api/profile/avatar and GET /api/profile/avatar/:user_id
    let s = Arc::clone(&state);
    let router = router.post("/api/profile/avatar", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            if req.body().is_empty() || req.body().len() > 2 * 1024 * 1024 {
                return settings_validation_response("avatar", "must be an image no larger than 2 MB");
            }
            let content_type = req.header_str(&header::CONTENT_TYPE).unwrap_or("");
            let (extension, accepted_type) = match content_type {
                "image/png" => ("png", "image/png"),
                "image/jpeg" => ("jpg", "image/jpeg"),
                "image/webp" => ("webp", "image/webp"),
                _ => return settings_validation_response("avatar", "must be PNG, JPG, or WebP"),
            };
            let bytes = req.body();
            let valid_signature = match extension {
                "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "jpg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
                "webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
                _ => false,
            };
            if !valid_signature {
                return settings_validation_response("avatar", "image contents do not match the selected type");
            }
            let key = format!("avatars/{}.{}", user.id, extension);
            if let Err(error) = s.store.put(&key, bytes.clone(), Some(accepted_type)).await {
                return error.into_response();
            }
            let prior = s.db.query_one(
                "SELECT avatar_key FROM users WHERE id = ?",
                &[wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await;
            if let Ok(Some(row)) = prior
                && let Ok(Some(old_key)) = row.opt_text("avatar_key")
                && old_key != key
            {
                let _ = s.store.delete(&old_key).await;
            }
            match s.db.execute(
                "UPDATE users SET avatar_key = ? WHERE id = ?",
                &[wasi_forge::db::SqlValue::from(key.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.avatar.update", Some(("user", &user.id)), serde_json::json!({})).await;
                    Json(serde_json::json!({ "avatar_url": format!("/api/profile/avatar/{}", user.id) })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/profile/avatar", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            if let Ok(Some(row)) =
                s.db.query_one(
                    "SELECT avatar_key FROM users WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                )
                .await
                && let Ok(Some(key)) = row.opt_text("avatar_key")
            {
                let _ = s.store.delete(&key).await;
            }
            match s
                .db
                .execute(
                    "UPDATE users SET avatar_key = NULL WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "settings.avatar.delete",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(serde_json::json!({ "deleted": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/profile/avatar/:user_id", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate(&s, &req).await {
                return error.into_response();
            }
            let user_id = match req.path_params().require("user_id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let row = match s
                .db
                .query_one(
                    "SELECT avatar_key FROM users WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(user_id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return ForgeError::NotFound("avatar not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            let key = match row.opt_text("avatar_key") {
                Ok(Some(key)) => key,
                Ok(None) => {
                    let mut response = Binary {
                        content_type: "image/png".to_owned(),
                        body: Bytes::new(),
                        content_disposition: None,
                    }
                    .into_response();
                    *response.status_mut() = StatusCode::NO_CONTENT;
                    return response;
                }
                Err(error) => return error.into_response(),
            };
            match s.store.get(&key).await {
                Ok(Some(object)) => Binary {
                    content_type: object
                        .meta
                        .content_type
                        .unwrap_or_else(|| "application/octet-stream".to_owned()),
                    body: object.bytes,
                    content_disposition: Some("inline".to_owned()),
                }
                .into_response(),
                Ok(None) => {
                    let mut response = Binary {
                        content_type: "image/png".to_owned(),
                        body: Bytes::new(),
                        content_disposition: None,
                    }
                    .into_response();
                    *response.status_mut() = StatusCode::NO_CONTENT;
                    response
                }
                Err(error) => error.into_response(),
            }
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
                Err(_) => {
                    return settings_validation_response("preferences", "invalid JSON payload");
                }
            };
            let Some(values) = patch.as_object() else {
                return settings_validation_response("preferences", "must be a JSON object");
            };
            for (field, accepted) in [
                ("theme", &["system", "light", "dark"][..]),
                ("density", &["comfortable", "compact"][..]),
                ("reading_layout", &["split", "list"][..]),
                ("remote_content", &["ask", "always", "never"][..]),
            ] {
                if let Some(value) = values.get(field)
                    && !value
                        .as_str()
                        .is_some_and(|value| accepted.contains(&value))
                {
                    return settings_validation_response(field, "contains an unsupported value");
                }
            }
            for field in [
                "shortcuts_enabled",
                "conversation_view",
                "latest_first",
                "track_opens_default",
                "notifications_enabled",
            ] {
                if values.get(field).is_some_and(|value| !value.is_boolean()) {
                    return settings_validation_response(field, "must be a boolean");
                }
            }
            if let Some(value) = values.get("undo_send_seconds")
                && !value
                    .as_u64()
                    .is_some_and(|seconds| [0, 5, 10, 15, 30].contains(&seconds))
            {
                return settings_validation_response(
                    "undo_send_seconds",
                    "must be 0, 5, 10, 15, or 30",
                );
            }
            if let Some(value) = values.get("trash_retention_days")
                && !value
                    .as_u64()
                    .is_some_and(|days| [0, 7, 30, 60].contains(&days))
            {
                return settings_validation_response(
                    "trash_retention_days",
                    "must be 0, 7, 30, or 60",
                );
            }
            if let Some(value) = values.get("time_zone")
                && !value.as_str().is_some_and(|zone| {
                    zone.len() <= 64
                        && !zone.is_empty()
                        && zone.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric()
                                || matches!(byte, b'/' | b'_' | b'-' | b'+')
                        })
                })
            {
                return settings_validation_response("time_zone", "must be an IANA time-zone name");
            }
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

    let s = Arc::clone(&state);
    let router = router.get("/api/settings/push/vapid-key", move |req| {
        let s = Arc::clone(&s);
        async move {
            let _user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            match crate::push::vapid_public_key(s.db.as_ref(), &s.secret_key, s.clock.now_unix())
                .await
            {
                Ok(public_key) => {
                    Json(serde_json::json!({ "public_key": public_key })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/settings/push/subscriptions", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct Input {
                endpoint: String,
                keys: Keys,
            }
            #[derive(Deserialize)]
            struct Keys {
                p256dh: String,
                auth: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: Input = match req.json() {
                Ok(input) => input,
                Err(_) => {
                    return settings_validation_response("subscription", "invalid JSON payload");
                }
            };
            match crate::push::save_subscription(
                s.db.as_ref(),
                &user.id,
                &input.endpoint,
                &input.keys.p256dh,
                &input.keys.auth,
                &s.secret_key,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(()) => Json(serde_json::json!({ "saved": true })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/settings/push/subscriptions", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct Input {
                endpoint: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: Input = match req.json() {
                Ok(input) => input,
                Err(_) => {
                    return settings_validation_response("subscription", "invalid JSON payload");
                }
            };
            match crate::push::remove_subscription(s.db.as_ref(), &user.id, &input.endpoint).await {
                Ok(removed) => Json(serde_json::json!({ "removed": removed })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/settings/auto-reply", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct MailboxQuery {
                mailbox_id: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let query: MailboxQuery = match req.query() {
                Ok(query) => query,
                Err(_) => return settings_validation_response("mailbox_id", "is required"),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            if !scope.contains(&query.mailbox_id) {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            }
            match s
                .db
                .query_one(
                    "SELECT enabled, subject, body_text, starts_at, ends_at, once_per_days
                 FROM auto_replies WHERE mailbox_id = ?",
                    &[wasi_forge::db::SqlValue::from(query.mailbox_id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => Json(serde_json::json!({
                    "enabled": row.bool("enabled").unwrap_or(false),
                    "subject": row.text("subject").unwrap_or_default(),
                    "body_text": row.text("body_text").unwrap_or_default(),
                    "starts_at": row.opt_i64("starts_at").ok().flatten(),
                    "ends_at": row.opt_i64("ends_at").ok().flatten(),
                    "once_per_days": row.i64("once_per_days").unwrap_or(4)
                }))
                .into_response(),
                Ok(None) => Json(serde_json::json!({
                    "enabled": false, "subject": "", "body_text": "",
                    "starts_at": null, "ends_at": null, "once_per_days": 4
                }))
                .into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/settings/auto-reply", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct AutoReplyInput {
                mailbox_id: String,
                enabled: bool,
                subject: String,
                body_text: String,
                #[serde(default)]
                starts_at: Option<i64>,
                #[serde(default)]
                ends_at: Option<i64>,
                #[serde(default = "default_reply_window")]
                once_per_days: i64,
            }
            fn default_reply_window() -> i64 { 4 }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: AutoReplyInput = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("auto_reply", "invalid JSON payload"),
            };
            if input.subject.len() > 200 || input.body_text.len() > 5_000 {
                return settings_validation_response("body_text", "subject or message is too long");
            }
            if ![1, 4, 7, 14].contains(&input.once_per_days) {
                return settings_validation_response("once_per_days", "must be 1, 4, 7, or 14");
            }
            if input.starts_at.zip(input.ends_at).is_some_and(|(starts, ends)| starts >= ends) {
                return settings_validation_response("ends_at", "must be later than the start time");
            }
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            }
            let now = s.clock.now_unix();
            match s.db.execute(
                "INSERT INTO auto_replies (mailbox_id, enabled, subject, body_text, starts_at, ends_at, once_per_days, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(mailbox_id) DO UPDATE SET enabled = excluded.enabled, subject = excluded.subject,
                   body_text = excluded.body_text, starts_at = excluded.starts_at, ends_at = excluded.ends_at,
                   once_per_days = excluded.once_per_days, updated_at = excluded.updated_at",
                &[
                    wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()),
                    wasi_forge::db::SqlValue::from(input.enabled),
                    wasi_forge::db::SqlValue::from(input.subject.trim()),
                    wasi_forge::db::SqlValue::from(input.body_text.trim()),
                    wasi_forge::db::SqlValue::from(input.starts_at),
                    wasi_forge::db::SqlValue::from(input.ends_at),
                    wasi_forge::db::SqlValue::from(input.once_per_days),
                    wasi_forge::db::SqlValue::from(now),
                ],
            ).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.auto_reply.update", Some(("mailbox", &input.mailbox_id)), serde_json::json!({ "enabled": input.enabled })).await;
                    Json(serde_json::json!({ "saved": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/settings/aliases", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct MailboxQuery { mailbox_id: String }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let query: MailboxQuery = match req.query() {
                Ok(query) => query,
                Err(_) => return settings_validation_response("mailbox_id", "is required"),
            };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly).await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&query.mailbox_id) {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            }
            match s.db.query(
                "SELECT id, address, display_name FROM mailbox_aliases WHERE mailbox_id = ? ORDER BY address",
                &[wasi_forge::db::SqlValue::from(query.mailbox_id.as_str())],
            ).await {
                Ok(rows) => Json(serde_json::json!({ "aliases": rows.into_iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "address": row.text("address").unwrap_or_default(),
                    "display_name": row.text("display_name").unwrap_or_default()
                })).collect::<Vec<_>>() })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/settings/aliases", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct AliasInput { mailbox_id: String, address: String, #[serde(default)] display_name: String }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: AliasInput = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("alias", "invalid JSON payload"),
            };
            let address = input.address.trim().to_ascii_lowercase();
            if !wasi_forge::validation::is_valid_email(&address) || input.display_name.len() > 80 {
                return settings_validation_response("address", "must be a valid email address");
            }
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            }
            if let Ok(Some(_)) = s.db.query_one(
                "SELECT id FROM mailbox_aliases WHERE address = ?",
                &[wasi_forge::db::SqlValue::from(address.as_str())],
            ).await {
                return settings_validation_response("address", "is already in use");
            }
            let id = match password::generate_opaque_token("als") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            match s.db.execute(
                "INSERT INTO mailbox_aliases (id, mailbox_id, address, display_name, created_at) VALUES (?, ?, ?, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()),
                    wasi_forge::db::SqlValue::from(address.as_str()),
                    wasi_forge::db::SqlValue::from(input.display_name.trim()),
                    wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                ],
            ).await {
                Ok(_) => {
                    if let Err(error) = sync_cloudflare_address(&s, &address, true).await {
                        let _ = s.db.execute(
                            "DELETE FROM mailbox_aliases WHERE id = ?",
                            &[wasi_forge::db::SqlValue::from(id.as_str())],
                        ).await;
                        return error.into_response();
                    }
                    audit_request(&s, &req, Some(&user.id), "settings.alias.create", Some(("alias", &id)), serde_json::json!({})).await;
                    let mut response = Json(serde_json::json!({ "id": id, "address": address, "display_name": input.display_name.trim() })).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/settings/aliases/:id", move |req| {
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
            let Some(alias) = (match s.db.query_one(
                "SELECT address FROM mailbox_aliases WHERE id = ? AND mailbox_id IN (
                    SELECT mailbox_id FROM mailbox_members WHERE user_id = ? AND permission = 'full_access'
                )",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(user.id.as_str()),
                ],
            ).await {
                Ok(alias) => alias,
                Err(error) => return error.into_response(),
            }) else {
                return ForgeError::NotFound("alias not found".to_owned()).into_response();
            };
            let address = alias.text("address").unwrap_or_default();
            if let Err(error) = sync_cloudflare_address(&s, &address, false).await {
                return error.into_response();
            }
            match s.db.execute(
                "DELETE FROM mailbox_aliases WHERE id = ? AND mailbox_id IN (SELECT mailbox_id FROM mailbox_members WHERE user_id = ? AND permission = 'full_access')",
                &[wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(0) => ForgeError::NotFound("alias not found".to_owned()).into_response(),
                Ok(_) => Json(serde_json::json!({ "deleted": true })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/settings/mailboxes/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            let permission = match s.db.query_one(
                "SELECT permission FROM mailbox_members WHERE mailbox_id = ? AND user_id = ?",
                &[wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(Some(row)) => row.text("permission").unwrap_or_else(|_| "read_only".to_owned()),
                Ok(None) => return ForgeError::NotFound("mailbox not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            match s.db.query_one(
                "SELECT m.id, m.address, m.display_name, COALESCE(ms.signature, '') AS signature,
                        COALESCE(ms.avatar_key, '') AS avatar_key, COALESCE(ms.sharing_enabled, 0) AS sharing_enabled
                 FROM mailboxes m LEFT JOIN mailbox_settings ms ON ms.mailbox_id = m.id WHERE m.id = ?",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(Some(row)) => Json(serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "address": row.text("address").unwrap_or_default(),
                    "display_name": row.text("display_name").unwrap_or_default(),
                    "signature": row.text("signature").unwrap_or_default(),
                    "avatar_key": row.text("avatar_key").unwrap_or_default(),
                    "sharing_enabled": row.bool("sharing_enabled").unwrap_or(false),
                    "permission": permission
                })).into_response(),
                Ok(None) => ForgeError::NotFound("mailbox not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/settings/mailboxes/:id/avatar", move |req| {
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
            if !scope.contains(&id) {
                return ForgeError::NotFound("avatar not found".to_owned()).into_response();
            }
            let row = match s
                .db
                .query_one(
                    "SELECT avatar_key FROM mailbox_settings WHERE mailbox_id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return ForgeError::NotFound("avatar not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            let key = match row.opt_text("avatar_key") {
                Ok(Some(key)) => key,
                _ => return ForgeError::NotFound("avatar not found".to_owned()).into_response(),
            };
            match s.store.get(&key).await {
                Ok(Some(object)) => Binary {
                    content_type: object
                        .meta
                        .content_type
                        .unwrap_or_else(|| "application/octet-stream".to_owned()),
                    body: object.bytes,
                    content_disposition: Some("inline".to_owned()),
                }
                .into_response(),
                Ok(None) => ForgeError::NotFound("avatar not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/settings/mailboxes/:id/avatar", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            if req.body().is_empty() || req.body().len() > 2 * 1024 * 1024 {
                return settings_validation_response("avatar", "must be an image no larger than 2 MB");
            }
            let content_type = req.header_str(&header::CONTENT_TYPE).unwrap_or("");
            let (extension, mime) = match content_type {
                "image/png" => ("png", "image/png"),
                "image/jpeg" => ("jpg", "image/jpeg"),
                "image/webp" => ("webp", "image/webp"),
                _ => return settings_validation_response("avatar", "must be PNG, JPG, or WebP"),
            };
            let bytes = req.body();
            let valid = match extension {
                "png" => bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "jpg" => bytes.starts_with(&[0xff, 0xd8, 0xff]),
                "webp" => bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
                _ => false,
            };
            if !valid { return settings_validation_response("avatar", "image contents do not match the selected type"); }
            let key = format!("mailbox-avatars/{id}.{extension}");
            if let Err(error) = s.store.put(&key, bytes.clone(), Some(mime)).await { return error.into_response(); }
            let old = s.db.query_one("SELECT avatar_key, signature FROM mailbox_settings WHERE mailbox_id = ?", &[wasi_forge::db::SqlValue::from(id.as_str())]).await;
            if let Ok(Some(row)) = old
                && let Ok(Some(old_key)) = row.opt_text("avatar_key")
                && old_key != key { let _ = s.store.delete(&old_key).await; }
            let updated = match s.db.execute("UPDATE mailbox_settings SET avatar_key = ?, updated_at = ? WHERE mailbox_id = ?", &[
                wasi_forge::db::SqlValue::from(key.as_str()), wasi_forge::db::SqlValue::from(s.clock.now_unix()), wasi_forge::db::SqlValue::from(id.as_str()),
            ]).await { Ok(updated) => updated, Err(error) => return error.into_response() };
            if updated == 0
                && let Err(error) = s.db.execute("INSERT INTO mailbox_settings (mailbox_id, signature, sharing_enabled, trash_retention_days, updated_at, avatar_key) VALUES (?, '', 0, 30, ?, ?)", &[
                    wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(s.clock.now_unix()), wasi_forge::db::SqlValue::from(key.as_str()),
                ]).await { return error.into_response(); }
            audit_request(&s, &req, Some(&user.id), "settings.mailbox.avatar", Some(("mailbox", &id)), serde_json::json!({})).await;
            Json(serde_json::json!({ "avatar_url": format!("/api/settings/mailboxes/{id}/avatar") })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/settings/mailboxes/:id/avatar", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            if let Ok(Some(row)) = s.db.query_one("SELECT avatar_key FROM mailbox_settings WHERE mailbox_id = ?", &[wasi_forge::db::SqlValue::from(id.as_str())]).await
                && let Ok(Some(key)) = row.opt_text("avatar_key") { let _ = s.store.delete(&key).await; }
            match s.db.execute("UPDATE mailbox_settings SET avatar_key = NULL, updated_at = ? WHERE mailbox_id = ?", &[
                wasi_forge::db::SqlValue::from(s.clock.now_unix()), wasi_forge::db::SqlValue::from(id.as_str()),
            ]).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.mailbox.avatar.delete", Some(("mailbox", &id)), serde_json::json!({})).await;
                    Json(serde_json::json!({ "deleted": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/settings/mailboxes/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let input: MailboxSettingsInput = match req.json() { Ok(input) => input, Err(_) => return settings_validation_response("mailbox", "invalid JSON payload") };
            if input.display_name.trim().is_empty() || input.display_name.len() > 80 || input.signature.len() > 20_000 {
                return settings_validation_response("display_name", "display name or signature is too long");
            }
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            let signature = sanitize_email_html(input.signature.trim(), false);
            if let Err(error) = s.db.execute("UPDATE mailboxes SET display_name = ? WHERE id = ?", &[
                wasi_forge::db::SqlValue::from(input.display_name.trim()), wasi_forge::db::SqlValue::from(id.as_str()),
            ]).await { return error.into_response(); }
            let now = s.clock.now_unix();
            let updated = match s.db.execute(
                "UPDATE mailbox_settings SET signature = ?, updated_at = ? WHERE mailbox_id = ?",
                &[wasi_forge::db::SqlValue::from(signature.as_str()), wasi_forge::db::SqlValue::from(now), wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(updated) => updated, Err(error) => return error.into_response(),
            };
            if updated == 0
                && let Err(error) = s.db.execute(
                    "INSERT INTO mailbox_settings (mailbox_id, signature, sharing_enabled, trash_retention_days, updated_at, avatar_key) VALUES (?, ?, 0, 30, ?, NULL)",
                    &[wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(signature.as_str()), wasi_forge::db::SqlValue::from(now)],
                ).await { return error.into_response(); }
            audit_request(&s, &req, Some(&user.id), "settings.mailbox.update", Some(("mailbox", &id)), serde_json::json!({})).await;
            Json(serde_json::json!({ "saved": true, "signature": signature })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/settings/mailboxes/:id/sharing", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            match s.db.query(
                "SELECT u.id, u.email, u.display_name, mm.permission FROM mailbox_members mm JOIN users u ON u.id = mm.user_id WHERE mm.mailbox_id = ? ORDER BY u.email",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(rows) => Json(serde_json::json!({ "members": rows.into_iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(), "email": row.text("email").unwrap_or_default(),
                    "display_name": row.text("display_name").unwrap_or_default(), "permission": row.text("permission").unwrap_or_default()
                })).collect::<Vec<_>>() })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/settings/mailboxes/:id/sharing", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let input: MailboxSharingInput = match req.json() { Ok(input) => input, Err(_) => return settings_validation_response("sharing", "invalid JSON payload") };
            let email = input.email.trim().to_ascii_lowercase();
            let permission = match input.permission.as_str() { "read_only" => "read_only", "full_access" => "full_access", _ => return settings_validation_response("permission", "must be read or write") };
            if !wasi_forge::validation::is_valid_email(&email) { return settings_validation_response("email", "must be a valid email address"); }
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            let member = match s.db.query_one("SELECT id FROM users WHERE email = ?", &[wasi_forge::db::SqlValue::from(email.as_str())]).await {
                Ok(Some(member)) => member, Ok(None) => return settings_validation_response("email", "no account exists for this address"),
                Err(error) => return error.into_response(),
            };
            let member_id = match member.text("id") { Ok(id) => id, Err(error) => return error.into_response() };
            if member_id == user.id { return settings_validation_response("email", "you already own this mailbox"); }
            let now = s.clock.now_unix();
            let exists = match s.db.query_one("SELECT user_id FROM mailbox_members WHERE mailbox_id = ? AND user_id = ?", &[
                wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(member_id.as_str()),
            ]).await { Ok(row) => row.is_some(), Err(error) => return error.into_response() };
            let result = if exists {
                s.db.execute("UPDATE mailbox_members SET permission = ? WHERE mailbox_id = ? AND user_id = ?", &[
                    wasi_forge::db::SqlValue::from(permission), wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(member_id.as_str()),
                ]).await
            } else {
                s.db.execute("INSERT INTO mailbox_members (mailbox_id, user_id, permission, created_at) VALUES (?, ?, ?, ?)", &[
                    wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(member_id.as_str()),
                    wasi_forge::db::SqlValue::from(permission), wasi_forge::db::SqlValue::from(now),
                ]).await
            };
            match result {
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.mailbox.share", Some(("mailbox", &id)), serde_json::json!({ "member_id": member_id, "permission": permission })).await;
                    let mut response = Json(serde_json::json!({ "shared": true })).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/settings/mailboxes/:id/sharing/:user_id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let member_id = match req.path_params().require("user_id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            if member_id == user.id { return settings_validation_response("user_id", "the mailbox owner cannot remove themselves"); }
            let owner_count = match s.db.query_one("SELECT COUNT(*) AS count FROM mailbox_members WHERE mailbox_id = ? AND permission = 'full_access'", &[wasi_forge::db::SqlValue::from(id.as_str())]).await {
                Ok(Some(row)) => row.i64("count").unwrap_or(0), Ok(None) => 0, Err(error) => return error.into_response(),
            };
            let target = match s.db.query_one("SELECT permission FROM mailbox_members WHERE mailbox_id = ? AND user_id = ?", &[
                wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(member_id.as_str()),
            ]).await { Ok(row) => row, Err(error) => return error.into_response() };
            let Some(target) = target else { return ForgeError::NotFound("member not found".to_owned()).into_response(); };
            if target.text("permission").is_ok_and(|permission| permission == "full_access") && owner_count <= 1 {
                return settings_validation_response("user_id", "at least one write-access member must remain");
            }
            match s.db.execute("DELETE FROM mailbox_members WHERE mailbox_id = ? AND user_id = ?", &[
                wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(member_id.as_str()),
            ]).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.mailbox.unshare", Some(("mailbox", &id)), serde_json::json!({ "member_id": member_id })).await;
                    Json(serde_json::json!({ "removed": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    // API key CRUD. Secrets are returned only from the create response.
    let s = Arc::clone(&state);
    let router = router.get("/api/settings/api-keys", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            match s.db.query(
                "SELECT id, name, key_prefix, scopes, mailbox_ids, created_at, last_used_at, expires_at
                 FROM api_keys WHERE user_id = ? AND kind = 'personal' AND revoked_at IS NULL
                 ORDER BY created_at DESC",
                &[wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(rows) => {
                    let keys: Vec<serde_json::Value> = rows.into_iter().map(|row| serde_json::json!({
                        "id": row.text("id").unwrap_or_default(),
                        "name": row.text("name").unwrap_or_default(),
                        "prefix": row.text("key_prefix").unwrap_or_default(),
                        "scopes": row.text("scopes").unwrap_or_default().split(',').filter(|scope| !scope.is_empty()).collect::<Vec<_>>(),
                        "mailbox_ids": row.opt_text("mailbox_ids").ok().flatten().map(|ids| ids.split(',').filter(|id| !id.is_empty()).map(str::to_owned).collect::<Vec<_>>()),
                        "created_at": row.i64("created_at").unwrap_or_default(),
                        "last_used_at": row.opt_i64("last_used_at").ok().flatten(),
                        "expires_at": row.opt_i64("expires_at").ok().flatten()
                    })).collect();
                    Json(serde_json::json!({ "keys": keys })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/settings/api-keys", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct CreateKey {
                name: String,
                scopes: Vec<String>,
                #[serde(default)]
                mailbox_ids: Option<Vec<String>>,
                #[serde(default)]
                expires_in_days: Option<i64>,
            }
            const VALID_SCOPES: &[&str] = &[
                "messages:read",
                "messages:write",
                "send",
                "contacts",
                "calendar",
                "drive",
                "jmap",
                "mcp",
            ];
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: CreateKey = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("key", "invalid JSON payload"),
            };
            let name = input.name.trim();
            if name.is_empty() || name.len() > 80 {
                return settings_validation_response("name", "must be between 1 and 80 characters");
            }
            let scopes: BTreeSet<&str> = input.scopes.iter().map(String::as_str).collect();
            if scopes.is_empty() || scopes.iter().any(|scope| !VALID_SCOPES.contains(scope)) {
                return settings_validation_response("scopes", "select one or more supported scopes");
            }
            if input.expires_in_days.is_some_and(|days| ![30, 90, 365].contains(&days)) {
                return settings_validation_response("expires_in_days", "must be 30, 90, or 365");
            }
            let accessible = match crate::repo::list_accessible_mailboxes(s.db.as_ref(), &user.id).await {
                Ok(mailboxes) => mailboxes,
                Err(error) => return error.into_response(),
            };
            let requested_mailbox_ids = input.mailbox_ids;
            let mailbox_ids = requested_mailbox_ids.clone().map(|ids| {
                ids.into_iter().filter(|id| accessible.iter().any(|mailbox| mailbox.id == *id)).collect::<BTreeSet<_>>()
            });
            if requested_mailbox_ids.as_ref().is_some_and(|requested| {
                mailbox_ids.as_ref().map_or(0, BTreeSet::len) != requested.len()
            })
            {
                return settings_validation_response("mailbox_ids", "contains a mailbox you cannot access");
            }
            let raw = match password::generate_opaque_token("mg") {
                Ok(raw) => raw,
                Err(error) => return error.into_response(),
            };
            let random = raw.trim_start_matches("mg_");
            let Some(prefix) = random.get(..8) else {
                return ForgeError::Internal("could not generate API key".to_owned()).into_response();
            };
            let Some(secret) = random.get(8..40) else {
                return ForgeError::Internal("could not generate API key".to_owned()).into_response();
            };
            let token = format!("mg_{prefix}_{secret}");
            let token_hash = password::hash_token_sha256(&token);
            let id = match password::generate_opaque_token("key") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let scope_text = scopes.into_iter().collect::<Vec<_>>().join(",");
            let mailbox_text = mailbox_ids.as_ref().map(|ids| ids.iter().map(String::as_str).collect::<Vec<_>>().join(","));
            let expires_at = input.expires_in_days.map(|days| s.clock.now_unix().saturating_add(days * 86_400));
            match s.db.execute(
                "INSERT INTO api_keys (id, user_id, name, key_hash, key_prefix, kind, scopes, mailbox_ids, created_at, expires_at)
                 VALUES (?, ?, ?, ?, ?, 'personal', ?, ?, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(user.id.as_str()),
                    wasi_forge::db::SqlValue::from(name),
                    wasi_forge::db::SqlValue::from(token_hash.as_str()),
                    wasi_forge::db::SqlValue::from(prefix),
                    wasi_forge::db::SqlValue::from(scope_text.as_str()),
                    wasi_forge::db::SqlValue::from(mailbox_text.clone()),
                    wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                    wasi_forge::db::SqlValue::from(expires_at),
                ],
            ).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.api_key.create", Some(("api_key", &id)), serde_json::json!({ "scopes": scope_text })).await;
                    let mut response = Json(serde_json::json!({
                        "id": id, "name": name, "prefix": prefix, "token": token,
                        "scopes": scope_text.split(',').collect::<Vec<_>>(),
                        "mailbox_ids": mailbox_text,
                        "expires_at": expires_at
                    })).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/settings/api-keys/:id", move |req| {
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
            match s.db.execute(
                "UPDATE api_keys SET revoked_at = ? WHERE id = ? AND user_id = ? AND kind = 'personal' AND revoked_at IS NULL",
                &[
                    wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(user.id.as_str()),
                ],
            ).await {
                Ok(0) => ForgeError::NotFound("API key not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.api_key.revoke", Some(("api_key", &id)), serde_json::json!({})).await;
                    Json(serde_json::json!({ "revoked": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/settings/app-passwords", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .query(
                    "SELECT id, name, key_prefix, created_at, last_used_at
                 FROM api_keys WHERE user_id = ? AND kind = 'device' AND revoked_at IS NULL
                 ORDER BY created_at DESC",
                    &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(rows) => {
                    let keys: Vec<serde_json::Value> = rows
                        .into_iter()
                        .map(|row| {
                            serde_json::json!({
                                "id": row.text("id").unwrap_or_default(),
                                "label": row.text("name").unwrap_or_default(),
                                "prefix": row.text("key_prefix").unwrap_or_default(),
                                "created_at": row.i64("created_at").unwrap_or_default(),
                                "last_used_at": row.opt_i64("last_used_at").ok().flatten()
                            })
                        })
                        .collect();
                    Json(serde_json::json!({ "app_passwords": keys })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/settings/app-passwords", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct CreateAppPassword {
                label: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: CreateAppPassword = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("label", "invalid JSON payload"),
            };
            let label = input.label.trim();
            if label.is_empty() || label.len() > 80 {
                return settings_validation_response("label", "must be between 1 and 80 characters");
            }
            let raw = match password::generate_opaque_token("mg") {
                Ok(raw) => raw,
                Err(error) => return error.into_response(),
            };
            let random = raw.trim_start_matches("mg_");
            let Some(prefix) = random.get(..8) else {
                return ForgeError::Internal("could not generate app password".to_owned()).into_response();
            };
            let Some(secret) = random.get(8..40) else {
                return ForgeError::Internal("could not generate app password".to_owned()).into_response();
            };
            let secret = format!("mg_{prefix}_{secret}");
            let token_hash = password::hash_token_sha256(&secret);
            let id = match password::generate_opaque_token("device") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let now = s.clock.now_unix();
            if let Err(error) = s.db.execute(
                "INSERT INTO api_keys (id, user_id, name, key_hash, key_prefix, kind, scopes, mailbox_ids, created_at)
                 VALUES (?, ?, ?, ?, ?, 'device', 'jmap', NULL, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(user.id.as_str()),
                    wasi_forge::db::SqlValue::from(label),
                    wasi_forge::db::SqlValue::from(token_hash.as_str()),
                    wasi_forge::db::SqlValue::from(prefix),
                    wasi_forge::db::SqlValue::from(now),
                ],
            ).await {
                return error.into_response();
            }
            let origin = s.allowed_origins.first().cloned().unwrap_or_else(|| "https://localhost".to_owned());
            let server = format!("{}/.well-known/jmap", origin.trim_end_matches('/'));
            let qr_data = serde_json::json!({ "server": server, "username": user.email, "password": secret }).to_string();
            let qr_svg = match qr_svg(&qr_data) {
                Ok(svg) => svg,
                Err(error) => return error.into_response(),
            };
            audit_request(&s, &req, Some(&user.id), "settings.app_password.create", Some(("api_key", &id)), serde_json::json!({})).await;
            let mut response = Json(serde_json::json!({
                "id": id, "label": label, "password": secret, "server": server,
                "username": user.email, "qr_svg": qr_svg
            })).into_response();
            *response.status_mut() = StatusCode::CREATED;
            response
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/settings/app-passwords/:id", move |req| {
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
            match s.db.execute(
                "UPDATE api_keys SET revoked_at = ? WHERE id = ? AND user_id = ? AND kind = 'device' AND revoked_at IS NULL",
                &[
                    wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(user.id.as_str()),
                ],
            ).await {
                Ok(0) => ForgeError::NotFound("app password not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.app_password.revoke", Some(("api_key", &id)), serde_json::json!({})).await;
                    Json(serde_json::json!({ "revoked": true })).into_response()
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
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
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
                        wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()),
                        wasi_forge::db::SqlValue::from(slug.as_str()),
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
                    &[wasi_forge::db::SqlValue::from(input.mailbox_id.as_str())],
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
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()),
                        wasi_forge::db::SqlValue::from(slug.as_str()),
                        wasi_forge::db::SqlValue::from(name),
                        wasi_forge::db::SqlValue::from(next_order),
                        wasi_forge::db::SqlValue::from(input.color.as_deref()),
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
                            wasi_forge::db::SqlValue::from(folder_id.as_str()),
                            wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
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
                return ForgeError::NotFound("folder not found".to_owned()).into_response();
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
                            wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
                            wasi_forge::db::SqlValue::from(slug.as_str()),
                            wasi_forge::db::SqlValue::from(folder_id.as_str()),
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
                        wasi_forge::db::SqlValue::from(slug.as_str()),
                        wasi_forge::db::SqlValue::from(name),
                        wasi_forge::db::SqlValue::from(color),
                        wasi_forge::db::SqlValue::from(folder_id.as_str()),
                        wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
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
                            wasi_forge::db::SqlValue::from(folder_id.as_str()),
                            wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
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
                return ForgeError::NotFound("folder not found".to_owned()).into_response();
            };
            if system_role.is_some() {
                return validation_error("folder", "system folders cannot be deleted")
                    .into_response();
            }
            let inbox = match s
                .db
                .query_one(
                    "SELECT id FROM folders WHERE mailbox_id = ? AND system_role = 'inbox'",
                    &[wasi_forge::db::SqlValue::from(mailbox_id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => row.text("id").unwrap_or_default(),
                Ok(None) => {
                    return ForgeError::Internal("inbox folder missing".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            if let Err(error) = s
                .db
                .execute(
                    "UPDATE messages SET folder_id = ? WHERE folder_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(inbox.as_str()),
                        wasi_forge::db::SqlValue::from(folder_id.as_str()),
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
                        wasi_forge::db::SqlValue::from(folder_id.as_str()),
                        wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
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
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            }
            let rows = match s
                .db
                .query(
                    "SELECT id FROM folders WHERE mailbox_id = ? AND system_role IS NULL",
                    &[wasi_forge::db::SqlValue::from(input.mailbox_id.as_str())],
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
                            wasi_forge::db::SqlValue::from(order),
                            wasi_forge::db::SqlValue::from(id.as_str()),
                            wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()),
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

    // GET /api/messages/:id/spam-details
    let s = Arc::clone(&state);
    let router = router.get("/api/messages/:id/spam-details", move |req| {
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
            for mailbox_id in scope.mailbox_ids() {
                let row = match s
                    .db
                    .query_one(
                        "SELECT auth_results FROM messages WHERE id = ? AND mailbox_id = ?",
                        &[
                            wasi_forge::db::SqlValue::from(id.as_str()),
                            wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
                        ],
                    )
                    .await
                {
                    Ok(row) => row,
                    Err(error) => return error.into_response(),
                };
                if let Some(row) = row {
                    let parsed = row
                        .text("auth_results")
                        .ok()
                        .and_then(|value| serde_json::from_str::<serde_json::Value>(&value).ok())
                        .unwrap_or(serde_json::Value::Null);
                    return Json(serde_json::json!({ "spam": parsed["spam"] })).into_response();
                }
            }
            ForgeError::NotFound("message not found".to_owned()).into_response()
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
                if input.thread && matches!(input.action.as_str(), "read" | "unread") {
                    match set_thread_read(s.db.as_ref(), &scope, id, input.action == "read").await {
                        Ok(true) => {}
                        Ok(false) => {
                            return ForgeError::NotFound("message not found".to_owned())
                                .into_response();
                        }
                        Err(error) => return error.into_response(),
                    }
                } else if let Err(error) = apply_message_action(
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
            for mailbox_id in scope.mailbox_ids() {
                publish_message_counts_changed(&s, mailbox_id.as_str()).await;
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
                    return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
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
                            wasi_forge::db::SqlValue::from(mailbox_id),
                            wasi_forge::db::SqlValue::from(input.view.as_str()),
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
                Ok(mut page) => {
                    if let Ok(preferences) = get_prefs(s.db.as_ref(), &user.id).await {
                        if preferences.conversation_view {
                            collapse_conversation_messages(&mut page.items);
                        }
                        if !preferences.latest_first {
                            page.items.reverse();
                        }
                    }
                    Json(page).into_response()
                }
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

    let router = router.get("/sw.js", |_req| async {
        let mut response = Binary {
            content_type: "application/javascript; charset=utf-8".to_owned(),
            body: Bytes::from_static(SERVICE_WORKER_JS.as_bytes()),
            content_disposition: None,
        }
        .into_response();
        append_header(&mut response, header::CACHE_CONTROL, "no-cache");
        append_header(
            &mut response,
            header::HeaderName::from_static("service-worker-allowed"),
            "/",
        );
        response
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
                return ForgeError::Forbidden("admin role required".to_owned()).into_response();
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
                return ForgeError::BadRequest("logo must be PNG, JPEG, WebP, or GIF".to_owned())
                    .into_response();
            }
            let data = req.body().clone();
            if data.is_empty() || data.len() > 2 * 1024 * 1024 {
                return ForgeError::BadRequest("logo must be between 1 B and 2 MB".to_owned())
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
                    .unwrap_or_else(|| "WASI Mailer".to_owned()),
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
                Ok(None) => ForgeError::NotFound("logo not found".to_owned()).into_response(),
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
                return ForgeError::NotFound("message not found in this view".to_owned())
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
            let requested_images = req.query::<DetailQuery>().unwrap_or_default().images == Some(1);
            let remote_content = get_prefs(s.db.as_ref(), &user.id)
                .await
                .map(|prefs| prefs.remote_content)
                .unwrap_or_else(|_| "ask".to_owned());
            let allow_images =
                remote_content == "always" || (requested_images && remote_content == "ask");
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
                Ok(None) => ForgeError::NotFound("message not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // GET /api/export/messages?mailbox_id=...&format=mbox
    let s = Arc::clone(&state);
    let router = router.get("/api/export/messages", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Debug, Default, Deserialize)]
            struct ExportQuery {
                mailbox_id: Option<String>,
                format: Option<String>,
            }
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let query: ExportQuery = req.query().unwrap_or_default();
            if query.format.as_deref().unwrap_or("mbox") != "mbox" {
                return ForgeError::BadRequest("only mbox export is supported".to_owned()).into_response();
            }
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            let Some(mailbox_id) = query.mailbox_id else {
                return settings_validation_response("mailbox_id", "is required");
            };
            if !scope.contains(&mailbox_id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            let mut output = Vec::new();
            let mut offset = 0_i64;
            loop {
                let rows = match s.db.query(
                    "SELECT id, raw_storage_key, sender_name, sender_address, recipient_addresses, subject, body_text, received_at
                     FROM messages WHERE mailbox_id = ? ORDER BY received_at, id LIMIT 500 OFFSET ?",
                    &[wasi_forge::db::SqlValue::from(mailbox_id.as_str()), wasi_forge::db::SqlValue::from(offset)],
                ).await {
                    Ok(rows) => rows, Err(error) => return error.into_response(),
                };
                let page_len = rows.len();
                for row in rows {
                let raw_key = match row.opt_text("raw_storage_key") {
                    Ok(key) => key,
                    Err(error) => return error.into_response(),
                };
                let stored_raw = if let Some(key) = raw_key {
                    match s.store.get(&key).await {
                        Ok(Some(object)) => Some(object.bytes.to_vec()),
                        Ok(None) => None,
                        Err(error) => return error.into_response(),
                    }
                } else {
                    None
                };
                let raw = if let Some(raw) = stored_raw {
                    raw
                } else {
                    let safe = |name: &str| name.replace(['\r', '\n'], " ");
                    let sender_name = safe(&row.text("sender_name").unwrap_or_default());
                    let sender_address = safe(&row.text("sender_address").unwrap_or_default());
                    let from = if sender_name.is_empty() {
                        sender_address
                    } else {
                        format!("{sender_name} <{sender_address}>")
                    };
                    format!(
                        "From: {}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n",
                        from,
                        safe(&row.text("recipient_addresses").unwrap_or_default()),
                        safe(&row.text("subject").unwrap_or_default()),
                        row.i64("received_at").unwrap_or_default(),
                        row.text("body_text").unwrap_or_default(),
                    ).into_bytes()
                };
                output.extend_from_slice(b"From wasi-mailer-export\r\n");
                output.extend_from_slice(&raw);
                if !output.ends_with(b"\r\n") { output.extend_from_slice(b"\r\n"); }
                output.extend_from_slice(b"\r\n");
                }
                if page_len < 500 {
                    break;
                }
                offset += 500;
            }
            Binary {
                content_type: "application/mbox".to_owned(),
                body: Bytes::from(output),
                content_disposition: Some(format!("attachment; filename=\"mailbox-{mailbox_id}.mbox\"")),
            }.into_response()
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
                return ForgeError::NotFound("message not found".to_owned()).into_response();
            };
            let raw_key = match s
                .db
                .query_one(
                    "SELECT raw_storage_key FROM messages WHERE id = ? AND mailbox_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(detail.summary.mailbox_id.as_str()),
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
                        return ForgeError::NotFound("original message not found".to_owned())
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
                    return ForgeError::NotFound("message not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            let result = match s
                .db
                .query_one(
                    "SELECT auth_results FROM messages WHERE id = ? AND mailbox_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(detail.summary.mailbox_id.as_str()),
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
                            return ForgeError::Internal(format!(
                                "invalid authentication results: {error}"
                            ))
                            .into_response();
                        }
                    }
                }
                Ok(None) => {
                    return ForgeError::NotFound("message not found".to_owned()).into_response();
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
                return ForgeError::NotFound("message not found".to_owned()).into_response();
            };
            let rows = match s
                .db
                .query(
                    "SELECT id FROM messages WHERE mailbox_id = ? AND thread_id = ?
                     ORDER BY received_at ASC",
                    &[
                        wasi_forge::db::SqlValue::from(detail.summary.mailbox_id.as_str()),
                        wasi_forge::db::SqlValue::from(detail.summary.thread_id.as_str()),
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

    let s = Arc::clone(&state);
    let router = router.post("/api/messages/:id/unsubscribe", move |req| {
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
            let mut raw_bytes = None;
            for mailbox_id in scope.mailbox_ids() {
                match s
                    .db
                    .query_one(
                        "SELECT raw_storage_key FROM messages WHERE id = ? AND mailbox_id = ?",
                        &[
                            wasi_forge::db::SqlValue::from(id.as_str()),
                            wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
                        ],
                    )
                    .await
                {
                    Ok(Some(row)) => {
                        let key = match row.opt_text("raw_storage_key") {
                            Ok(Some(key)) => key,
                            Ok(None) => {
                                return ForgeError::BadRequest(
                                    "unsubscribe header unavailable".to_owned(),
                                )
                                .into_response();
                            }
                            Err(error) => return error.into_response(),
                        };
                        raw_bytes = match s.store.get(&key).await {
                            Ok(Some(object)) => Some(object.bytes),
                            Ok(None) => {
                                return ForgeError::NotFound(
                                    "message source unavailable".to_owned(),
                                )
                                .into_response();
                            }
                            Err(error) => return error.into_response(),
                        };
                        break;
                    }
                    Ok(None) => {}
                    Err(error) => return error.into_response(),
                }
            }
            let Some(raw_bytes) = raw_bytes else {
                return ForgeError::NotFound("message not found".to_owned()).into_response();
            };
            let links = raw_message_header(&raw_bytes, "List-Unsubscribe")
                .map(|value| unsubscribe_uris(&value))
                .unwrap_or_default();
            let one_click =
                raw_message_header(&raw_bytes, "List-Unsubscribe-Post").is_some_and(|value| {
                    value
                        .to_ascii_lowercase()
                        .contains("list-unsubscribe=one-click")
                });
            if one_click && let Some(url) = links.iter().find(|link| link.starts_with("https://")) {
                let uri = match url.parse::<http::Uri>() {
                    Ok(uri) => uri,
                    Err(_) => {
                        return ForgeError::BadRequest("invalid unsubscribe URL".to_owned())
                            .into_response();
                    }
                };
                let host = uri.host().unwrap_or_default();
                if uri.scheme_str() != Some("https")
                    || !host.contains('.')
                    || host.ends_with(".local")
                    || host.eq_ignore_ascii_case("localhost")
                    || host.parse::<std::net::IpAddr>().is_ok()
                {
                    return ForgeError::BadRequest("unsafe unsubscribe URL".to_owned())
                        .into_response();
                }
                return match s
                    .provider_http
                    .send(HttpRequest {
                        method: "POST".to_owned(),
                        url: url.clone(),
                        headers: vec![(
                            "Content-Type".to_owned(),
                            "application/x-www-form-urlencoded".to_owned(),
                        )],
                        body: Bytes::from_static(b"List-Unsubscribe=One-Click"),
                    })
                    .await
                {
                    Ok(response) if (200..300).contains(&response.status) => {
                        Json(serde_json::json!({"ok":true})).into_response()
                    }
                    Ok(_) => ForgeError::BadRequest("unsubscribe request was rejected".to_owned())
                        .into_response(),
                    Err(error) => error.into_response(),
                };
            }
            if let Some(mailto) = links
                .iter()
                .find(|link| link.starts_with("mailto:") && !link.contains(['\r', '\n']))
            {
                return Json(serde_json::json!({"mailto":mailto})).into_response();
            }
            ForgeError::BadRequest("no supported unsubscribe method".to_owned()).into_response()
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
                #[serde(default)]
                thread: bool,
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
            let result = if payload.thread {
                set_thread_read(s.db.as_ref(), &scope, &msg_id, payload.is_read).await
            } else {
                set_message_read(s.db.as_ref(), &scope, &msg_id, payload.is_read).await
            };
            match result {
                Ok(true) => {
                    for mailbox_id in scope.mailbox_ids() {
                        publish_message_counts_changed(&s, mailbox_id.as_str()).await;
                    }
                    Json(serde_json::json!({ "updated": true })).into_response()
                }
                Ok(false) => ForgeError::NotFound("message not found".to_owned()).into_response(),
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
                Ok(true) => {
                    for mailbox_id in scope.mailbox_ids() {
                        publish_message_counts_changed(&s, mailbox_id.as_str()).await;
                    }
                    Json(serde_json::json!({ "updated": true })).into_response()
                }
                Ok(false) => ForgeError::NotFound("message not found".to_owned()).into_response(),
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
                Ok(true) => {
                    for mailbox_id in scope.mailbox_ids() {
                        publish_message_counts_changed(&s, mailbox_id.as_str()).await;
                    }
                    Json(serde_json::json!({ "moved": true })).into_response()
                }
                Ok(false) => ForgeError::NotFound("message or target folder not found".to_owned())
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
                return ForgeError::NotFound("attachment not found".to_owned()).into_response();
            };
            if record.meta.content_type == "application/x-mailer-blocked" {
                return ForgeError::Forbidden("attachment blocked by workspace policy".to_owned())
                    .into_response();
            }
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
                    ForgeError::NotFound("attachment object missing".to_owned()).into_response()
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
            match first_run_setup_available(&s).await {
                Ok(true) => return Redirect::see_other("/setup").into_response(),
                Ok(false) => {}
                Err(error) => return error.into_response(),
            }
            if let Ok(user) = authenticate(&s, &req).await {
                let target = if user_needs_onboarding(&s, &user).await {
                    "/onboarding"
                } else {
                    "/inbox"
                };
                Redirect::found(target).into_response()
            } else {
                Redirect::found("/login").into_response()
            }
        }
    })?;

    // HTML Shell: POST /login
    let s = Arc::clone(&state);
    let router = router.post("/login", move |req| {
        let s = Arc::clone(&s);
        async move {
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let payload: LoginPayload = match req.form() {
                Ok(p) => p,
                Err(_) => {
                    let mut resp: Response = Html(render_login_page(
                        Some("Invalid login form"),
                        signup_open(&s).await,
                        branding.as_ref(),
                    ))
                    .into_response();
                    *resp.status_mut() = StatusCode::BAD_REQUEST;
                    return resp;
                }
            };
            match perform_login(&s, &payload.email, &payload.password).await {
                Ok(LoginOutcome::Authenticated(user, cookie)) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "auth.login.success",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    let target = if user_needs_onboarding(&s, &user).await {
                        "/onboarding"
                    } else {
                        "/inbox"
                    };
                    let mut resp = Redirect::see_other(target).into_response();
                    append_header(&mut resp, header::SET_COOKIE, &cookie);
                    resp
                }
                Ok(LoginOutcome::MfaRequired(user, cookie)) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "auth.login.mfa_required",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    let mut resp = Redirect::see_other("/login/mfa").into_response();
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
                        signup_open(&s).await,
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
                return Redirect::found("/login").into_response();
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
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            match get_message_detail_with_options(s.db.as_ref(), &scope, &msg_id, allow_images)
                .await
            {
                Ok(Some(detail)) => {
                    let unsubscribe_available =
                        match message_has_unsubscribe(&s, &scope, &msg_id).await {
                            Ok(available) => available,
                            Err(error) => return error.into_response(),
                        };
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
                    Html(render_message_page(
                        &ctx,
                        &detail,
                        allow_images,
                        unsubscribe_available,
                    ))
                    .into_response()
                }
                Ok(None) => ForgeError::NotFound("message not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    // Email templates are scoped to the signed-in user.
    let s = Arc::clone(&state);
    let router = router.get("/api/email-templates", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .query(
                    "SELECT id, name, subject, body_html, body_text, created_at, updated_at
                     FROM email_templates WHERE user_id = ? ORDER BY name",
                    &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(rows) => {
                    let mut templates = Vec::with_capacity(rows.len());
                    for row in rows {
                        let template: Result<serde_json::Value> = (|| {
                            Ok(serde_json::json!({
                                "id": row.text("id")?,
                                "name": row.text("name")?,
                                "subject": row.text("subject")?,
                                "body_html": row.text("body_html")?,
                                "body_text": row.text("body_text")?,
                                "created_at": row.i64("created_at")?,
                                "updated_at": row.i64("updated_at")?,
                            }))
                        })();
                        let template = match template {
                            Ok(template) => template,
                            Err(error) => return error.into_response(),
                        };
                        templates.push(template);
                    }
                    Json(serde_json::json!({ "templates": templates })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/email-templates", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: EmailTemplateInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let name = input.name.trim();
            if name.is_empty() {
                return ForgeError::BadRequest("template name is required".to_owned())
                    .into_response();
            }
            let id = match password::generate_opaque_token("tmpl") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let now = s.clock.now_unix();
            let body_html = sanitize_email_html(&input.body_html, false);
            match s
                .db
                .execute(
                    "INSERT INTO email_templates
                     (id, user_id, name, subject, body_html, body_text, created_at, updated_at)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                        wasi_forge::db::SqlValue::from(name),
                        wasi_forge::db::SqlValue::from(input.subject.as_str()),
                        wasi_forge::db::SqlValue::from(body_html.as_str()),
                        wasi_forge::db::SqlValue::from(input.body_text.as_str()),
                        wasi_forge::db::SqlValue::from(now),
                        wasi_forge::db::SqlValue::from(now),
                    ],
                )
                .await
            {
                Ok(_) => {
                    let mut response =
                        Json(serde_json::json!({"id":id,"name":name})).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/email-templates/:id", move |req| {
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
            let input: EmailTemplateInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let name = input.name.trim();
            if name.is_empty() {
                return ForgeError::BadRequest("template name is required".to_owned())
                    .into_response();
            }
            let body_html = sanitize_email_html(&input.body_html, false);
            match s
                .db
                .execute(
                    "UPDATE email_templates SET name = ?, subject = ?, body_html = ?,
                     body_text = ?, updated_at = ? WHERE id = ? AND user_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(name),
                        wasi_forge::db::SqlValue::from(input.subject.as_str()),
                        wasi_forge::db::SqlValue::from(body_html.as_str()),
                        wasi_forge::db::SqlValue::from(input.body_text.as_str()),
                        wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                Ok(1) => Json(serde_json::json!({"updated":true})).into_response(),
                Ok(_) => ForgeError::NotFound("template not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/email-templates/:id", move |req| {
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
            match s
                .db
                .execute(
                    "DELETE FROM email_templates WHERE id = ? AND user_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                Ok(1) => Json(serde_json::json!({"deleted":true})).into_response(),
                Ok(_) => ForgeError::NotFound("template not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    // GET /api/drafts/:id returns a saved draft and its stored attachments.
    let s = Arc::clone(&state);
    let router = router.get("/api/drafts/:id", move |req| {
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
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if scope.mailbox_ids().is_empty() {
                return ForgeError::NotFound("draft not found".to_owned()).into_response();
            }
            let placeholders = std::iter::repeat_n("?", scope.mailbox_ids().len())
                .collect::<Vec<_>>()
                .join(", ");
            let mut params = vec![wasi_forge::db::SqlValue::from(id.as_str())];
            params.extend(
                scope
                    .mailbox_ids()
                    .iter()
                    .map(|mailbox_id| wasi_forge::db::SqlValue::from(mailbox_id.as_str())),
            );
            let sql = format!(
                "SELECT id, mailbox_id, recipient_addresses, cc_addresses, bcc_addresses,
                        subject, body_text, body_html, in_reply_to, references_header
                 FROM messages WHERE id = ? AND mailbox_id IN ({placeholders})
                   AND folder_id IN (SELECT id FROM folders WHERE slug = 'drafts')"
            );
            let row = match s.db.query_one(&sql, &params).await {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return ForgeError::NotFound("draft not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            let attachment_rows = match s
                .db
                .query(
                    "SELECT filename, content_type, content_id, storage_key
                 FROM attachments WHERE message_id = ? ORDER BY created_at, id",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let mut attachments = Vec::with_capacity(attachment_rows.len());
            for attachment in attachment_rows {
                let key = match attachment.text("storage_key") {
                    Ok(key) => key,
                    Err(error) => return error.into_response(),
                };
                let object = match s.store.get(&key).await {
                    Ok(Some(object)) => object,
                    Ok(None) => {
                        return ForgeError::NotFound("draft attachment not found".to_owned())
                            .into_response();
                    }
                    Err(error) => return error.into_response(),
                };
                attachments.push(serde_json::json!({
                    "filename": attachment.text("filename").unwrap_or_default(),
                    "content_type": attachment.text("content_type").unwrap_or_default(),
                    "content_id": attachment.opt_text("content_id").ok().flatten(),
                    "data_base64": base64::engine::general_purpose::STANDARD.encode(&object.bytes),
                }));
            }
            let addresses = |value: String| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|address| !address.is_empty())
                    .map(ToOwned::to_owned)
                    .collect::<Vec<_>>()
            };
            Json(serde_json::json!({
                "id": row.text("id").unwrap_or_default(),
                "mailbox_id": row.text("mailbox_id").unwrap_or_default(),
                "to": addresses(row.text("recipient_addresses").unwrap_or_default()),
                "cc": addresses(row.text("cc_addresses").unwrap_or_default()),
                "bcc": addresses(row.text("bcc_addresses").unwrap_or_default()),
                "subject": row.text("subject").unwrap_or_default(),
                "body_text": row.text("body_text").unwrap_or_default(),
                "body_html": row.opt_text("body_html").ok().flatten().unwrap_or_default(),
                "in_reply_to": row.opt_text("in_reply_to").ok().flatten(),
                "references": row.opt_text("references_header").ok().flatten(),
                "attachments": attachments,
            }))
            .into_response()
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
            let mut input: DraftInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            input.body_html = input
                .body_html
                .map(|html| sanitize_email_html(&html, false));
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
            match save_draft(
                s.db.as_ref(),
                s.store.as_ref(),
                &send_scope,
                &input,
                s.clock.now_unix(),
            )
            .await
            {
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
            let mut input: DraftInput = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            input.body_html = input
                .body_html
                .map(|html| sanitize_email_html(&html, false));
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
                s.store.as_ref(),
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
            match delete_draft(s.db.as_ref(), s.store.as_ref(), &send_scope, &draft_id).await {
                Ok(true) => Json(serde_json::json!({ "deleted": true })).into_response(),
                Ok(false) => ForgeError::NotFound("draft not found".to_owned()).into_response(),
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
            let request: ComposeSendRequest = match req.json() {
                Ok(p) => p,
                Err(e) => return e.into_response(),
            };
            let mut input = request.input;
            input.body_html = input
                .body_html
                .map(|html| sanitize_email_html(&html, false));
            input.tracking_base_url = s.allowed_origins.first().cloned();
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
            if input.track_opens.is_none() {
                input.track_opens = Some(
                    get_prefs(s.db.as_ref(), &user.id)
                        .await
                        .map(|preferences| preferences.track_opens_default)
                        .unwrap_or(false),
                );
            }
            let alias_id = input
                .mailbox_id
                .strip_prefix("alias:")
                .map(ToOwned::to_owned);
            if let Some(alias_id) = alias_id.as_deref() {
                let alias_mailbox = match s.db.query_one(
                    "SELECT mailbox_id FROM mailbox_aliases WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(alias_id)],
                ).await {
                    Ok(Some(row)) => match row.text("mailbox_id") {
                        Ok(mailbox_id) if send_scope.contains(&mailbox_id) => mailbox_id,
                        _ => return ForgeError::NotFound("mailbox alias not found".to_owned()).into_response(),
                    },
                    Ok(None) => return ForgeError::NotFound("mailbox alias not found".to_owned()).into_response(),
                    Err(error) => return error.into_response(),
                };
                input.mailbox_id = alias_mailbox;
            }
            let send_result = if let Some(alias_id) = alias_id.as_deref() {
                send_message_from_alias(
                    s.db.as_ref(),
                    s.store.as_ref(),
                    s.transport_resolver.as_ref(),
                    &send_scope,
                    &input,
                    alias_id,
                    now,
                )
                .await
            } else {
                send_message(
                    s.db.as_ref(),
                    s.store.as_ref(),
                    s.transport_resolver.as_ref(),
                    &send_scope,
                    &input,
                    now,
                )
                .await
            };
            match send_result {
                Ok(res) => {
                    let scheduled_at = request.send_at.filter(|at| *at > now);
                    let undo_until = if scheduled_at.is_none() {
                        let undo_seconds = get_prefs(s.db.as_ref(), &user.id)
                            .await
                            .map(|prefs| prefs.undo_send_seconds)
                            .unwrap_or_default();
                        (undo_seconds > 0)
                            .then(|| now.saturating_add(i64::from(undo_seconds)))
                    } else {
                        None
                    };
                    if let Some(dispatch_at) = scheduled_at.or(undo_until) {
                        if let Err(error) = s.db.execute(
                            "UPDATE outbound_jobs SET next_attempt_at = ?, updated_at = ? WHERE message_id = ? AND status = 'queued'",
                            &[
                                wasi_forge::db::SqlValue::from(dispatch_at),
                                wasi_forge::db::SqlValue::from(now),
                                wasi_forge::db::SqlValue::from(res.id.as_str()),
                            ],
                        ).await {
                            return error.into_response();
                        }
                        if scheduled_at.is_some()
                            && let Err(error) = s.db.execute(
                                "UPDATE messages SET folder_id = (
                                     SELECT scheduled.id FROM folders scheduled
                                     WHERE scheduled.mailbox_id = messages.mailbox_id AND scheduled.slug = 'scheduled'
                                 ) WHERE id = ?",
                                &[wasi_forge::db::SqlValue::from(res.id.as_str())],
                            ).await
                        {
                            return error.into_response();
                        }
                        if scheduled_at.is_none()
                            && let Err(error) = enqueue_outbound_message(&s, &res.id).await
                        {
                            return error.into_response();
                        }
                    } else if let Err(error) = enqueue_outbound_message(&s, &res.id).await {
                        return error.into_response();
                    }
                    let _ = s
                        .events
                        .publish(RealtimeEvent {
                            topic: format!("mailbox:{}", input.mailbox_id),
                            event_type: "message.queued".to_owned(),
                            payload: serde_json::json!({
                                "id": res.id,
                                "thread_id": res.thread_id,
                                "mailbox_id": input.mailbox_id,
                            }),
                            timestamp: now,
                        })
                        .await;
                    let mut resp = Json(serde_json::json!({
                        "id": res.id,
                        "thread_id": res.thread_id,
                        "raw_storage_key": res.raw_storage_key,
                        "status": res.status,
                        "scheduled": scheduled_at.is_some(),
                        "undo_until": undo_until,
                    })).into_response();
                    *resp.status_mut() = StatusCode::ACCEPTED;
                    resp
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    // POST /api/outbound/:id/undo cancels only jobs still in their undo window.
    let s = Arc::clone(&state);
    let router = router.post("/api/outbound/:id/undo", move |req| {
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
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            let row = match s.db.query_one(
                "SELECT m.mailbox_id, j.status, j.next_attempt_at
                 FROM messages m JOIN outbound_jobs j ON j.message_id = m.id WHERE m.id = ?",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(Some(row)) => row,
                Ok(None) => return ForgeError::NotFound("outbound job not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            let mailbox_id = match row.text("mailbox_id") {
                Ok(mailbox_id) => mailbox_id,
                Err(error) => return error.into_response(),
            };
            let status = match row.text("status") {
                Ok(status) => status,
                Err(error) => return error.into_response(),
            };
            let undo_until = match row.opt_i64("next_attempt_at") {
                Ok(Some(until)) => until,
                Ok(None) => return ForgeError::BadRequest("message is no longer undoable".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            let now = s.clock.now_unix();
            if !scope.contains(&mailbox_id) {
                return ForgeError::NotFound("outbound job not found".to_owned()).into_response();
            }
            if status != "queued" || undo_until <= now {
                return ForgeError::BadRequest("message is no longer undoable".to_owned()).into_response();
            }
            match s.db.execute(
                "UPDATE outbound_jobs SET status = 'cancelled', next_attempt_at = NULL, updated_at = ?
                 WHERE message_id = ? AND status = 'queued' AND next_attempt_at > ?",
                &[
                    wasi_forge::db::SqlValue::from(now),
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(now),
                ],
            ).await {
                Ok(1) => {
                    if let Err(error) = s.db.execute(
                        "UPDATE messages SET folder_id = (
                             SELECT drafts.id FROM folders drafts
                             WHERE drafts.mailbox_id = messages.mailbox_id AND drafts.slug = 'drafts'
                         ) WHERE id = ?",
                        &[wasi_forge::db::SqlValue::from(id.as_str())],
                    ).await {
                        return error.into_response();
                    }
                    Json(serde_json::json!({"cancelled":true,"id":id})).into_response()
                }
                Ok(_) => ForgeError::BadRequest("message is no longer undoable".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    // POST /api/outbound/:id/retry
    let s = Arc::clone(&state);
    let router = router.post("/api/outbound/:id/retry", move |req| {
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
                MailboxPermission::SendOnBehalf,
            )
            .await
            {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            match retry_outbound_job(s.db.as_ref(), scope.mailbox_ids(), &id, s.clock.now_unix())
                .await
            {
                Ok(true) => {
                    if let Err(error) = enqueue_outbound_message(&s, &id).await {
                        return error.into_response();
                    }
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "outbound.retry",
                        Some(("outbound_job", &id)),
                        serde_json::json!({}),
                    )
                    .await;
                    let mut response = Json(serde_json::json!({
                        "id": id,
                        "status": "queued"
                    }))
                    .into_response();
                    *response.status_mut() = StatusCode::ACCEPTED;
                    response
                }
                Ok(false) => {
                    ForgeError::NotFound("outbound message not found".to_owned()).into_response()
                }
                Err(error) => error.into_response(),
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
            let mut events = match s.events.recent_for_topics(&topics, eq.since).await {
                Ok(events) => events,
                Err(error) => return error.into_response(),
            };
            if !scope.mailbox_ids().is_empty() {
                let placeholders = std::iter::repeat_n("?", scope.mailbox_ids().len())
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut params: Vec<wasi_forge::db::SqlValue> = scope
                    .mailbox_ids()
                    .iter()
                    .map(|id| wasi_forge::db::SqlValue::from(id.as_str()))
                    .collect();
                params.push(wasi_forge::db::SqlValue::from(eq.since));
                match s
                    .db
                    .query(
                        &format!(
                            "SELECT mailbox_id, event_type, payload_json, timestamp
                             FROM realtime_events WHERE mailbox_id IN ({placeholders}) AND timestamp >= ?
                             ORDER BY timestamp, id"
                        ),
                        &params,
                    )
                    .await
                {
                    Ok(rows) => {
                        for row in rows {
                            let payload_json = match row.text("payload_json") {
                                Ok(payload) => payload,
                                Err(error) => return error.into_response(),
                            };
                            let payload = match serde_json::from_str(&payload_json) {
                                Ok(payload) => payload,
                                Err(error) => {
                                    return ForgeError::Internal(format!(
                                        "stored realtime event is invalid: {error}"
                                    ))
                                    .into_response();
                                }
                            };
                            let mailbox_id = match row.text("mailbox_id") {
                                Ok(mailbox_id) => mailbox_id,
                                Err(error) => return error.into_response(),
                            };
                            let event_type = match row.text("event_type") {
                                Ok(event_type) => event_type,
                                Err(error) => return error.into_response(),
                            };
                            let timestamp = match row.i64("timestamp") {
                                Ok(timestamp) => timestamp,
                                Err(error) => return error.into_response(),
                            };
                            events.push(RealtimeEvent {
                                topic: format!("mailbox:{mailbox_id}"),
                                event_type,
                                payload,
                                timestamp,
                            });
                        }
                    }
                    Err(error) => return error.into_response(),
                }
            }
            events.sort_by_key(|event| event.timestamp);
            Json(serde_json::json!({ "events": events })).into_response()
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
                draft_id: Option<String>,
            }
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/login").into_response();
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
            let aliases = match list_compose_aliases(s.db.as_ref(), &sendable).await {
                Ok(aliases) => aliases,
                Err(error) => return error.into_response(),
            };
            let folders = list_folders(s.db.as_ref(), &read_scope)
                .await
                .unwrap_or_default();
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();

            let mut prefill = ComposePrefill {
                mailbox_id: cq
                    .mailbox_id
                    .clone()
                    .filter(|id| send_scope.contains(id))
                    .or_else(|| sendable.first().map(|m| m.id.clone()))
                    .unwrap_or_default(),
                to: cq.to.unwrap_or_default(),
                draft_id: cq.draft_id.clone(),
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
            Html(render_compose_page(
                &ctx, &sendable, &aliases, &prefill, None,
            ))
            .into_response()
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
                body_html: Option<String>,
                #[serde(default)]
                draft_id: Option<String>,
                #[serde(default)]
                in_reply_to: Option<String>,
            }
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/").into_response();
            };
            let form: ComposeForm = match req.form() {
                Ok(f) => f,
                Err(_) => {
                    return ForgeError::BadRequest("invalid compose form".to_owned())
                        .into_response();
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
            let alias_id = form
                .mailbox_id
                .strip_prefix("alias:")
                .map(ToOwned::to_owned);
            let mailbox_id = if let Some(alias_id) = alias_id.as_deref() {
                match s
                    .db
                    .query_one(
                        "SELECT mailbox_id FROM mailbox_aliases WHERE id = ?",
                        &[wasi_forge::db::SqlValue::from(alias_id)],
                    )
                    .await
                {
                    Ok(Some(row)) => match row.text("mailbox_id") {
                        Ok(id) if send_scope.contains(&id) => id,
                        _ => {
                            return ForgeError::NotFound("mailbox alias not found".to_owned())
                                .into_response();
                        }
                    },
                    Ok(None) => {
                        return ForgeError::NotFound("mailbox alias not found".to_owned())
                            .into_response();
                    }
                    Err(error) => return error.into_response(),
                }
            } else {
                form.mailbox_id.clone()
            };
            let split_csv = |raw: &str| -> Vec<String> {
                raw.split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            };
            let input = SendInput {
                mailbox_id: mailbox_id.clone(),
                to: split_csv(&form.to),
                cc: split_csv(&form.cc),
                bcc: split_csv(&form.bcc),
                subject: form.subject.clone(),
                body_text: form.body_text.clone(),
                body_html: form
                    .body_html
                    .clone()
                    .map(|html| sanitize_email_html(&html, false)),
                attachments: Vec::new(),
                in_reply_to: form.in_reply_to.clone().filter(|s| !s.trim().is_empty()),
                references: None,
                draft_id: form.draft_id.clone(),
                track_opens: None,
                follow_up_days: None,
                tracking_base_url: None,
            };
            let send_result = if let Some(alias_id) = alias_id.as_deref() {
                send_message_from_alias(
                    s.db.as_ref(),
                    s.store.as_ref(),
                    s.transport_resolver.as_ref(),
                    &send_scope,
                    &input,
                    alias_id,
                    s.clock.now_unix(),
                )
                .await
            } else {
                send_message(
                    s.db.as_ref(),
                    s.store.as_ref(),
                    s.transport_resolver.as_ref(),
                    &send_scope,
                    &input,
                    s.clock.now_unix(),
                )
                .await
            };
            match send_result {
                Ok(result) => {
                    if let Err(error) = enqueue_outbound_message(&s, &result.id).await {
                        return error.into_response();
                    }
                    Redirect::see_other("/inbox?folder=sent").into_response()
                }
                Err(e) => {
                    let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                        .await
                        .unwrap_or_default();
                    let sendable: Vec<_> = mailboxes
                        .iter()
                        .filter(|m| send_scope.contains(&m.id))
                        .cloned()
                        .collect();
                    let aliases = match list_compose_aliases(s.db.as_ref(), &sendable).await {
                        Ok(aliases) => aliases,
                        Err(error) => return error.into_response(),
                    };
                    let folders = list_folders(s.db.as_ref(), &send_scope)
                        .await
                        .unwrap_or_default();
                    let branding = get_workspace_branding(s.db.as_ref()).await.ok();
                    let prefill = ComposePrefill {
                        mailbox_id: mailbox_id.clone(),
                        alias_id,
                        to: form.to,
                        cc: form.cc,
                        bcc: form.bcc,
                        subject: form.subject,
                        body_text: form.body_text,
                        body_html: form.body_html.unwrap_or_default(),
                        draft_id: form.draft_id,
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
                        &aliases,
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

    // Admin account directory, lifecycle, permissions and primary-admin transfer.
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/accounts", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let query: AdminAccountsQuery = req.query().unwrap_or_default();
            let mut predicates = Vec::new();
            let mut params = Vec::new();
            if let Some(role) = query.role.as_deref().filter(|role| matches!(*role, "admin" | "member")) {
                predicates.push("role = ?");
                params.push(wasi_forge::db::SqlValue::from(role));
            }
            match query.status.as_deref() {
                Some("enabled") => predicates.push("disabled = FALSE AND deleted_at IS NULL"),
                Some("disabled") => predicates.push("disabled = TRUE AND deleted_at IS NULL"),
                Some("deleted") => predicates.push("deleted_at IS NOT NULL"),
                _ => {}
            }
            if let Some(search) = query.search.as_deref().filter(|value| !value.trim().is_empty()) {
                predicates.push("(lower(email) LIKE ? OR lower(display_name) LIKE ?)");
                let pattern = format!("%{}%", search.trim().to_ascii_lowercase());
                params.push(wasi_forge::db::SqlValue::from(pattern.as_str()));
                params.push(wasi_forge::db::SqlValue::from(pattern.as_str()));
            }
            let where_clause = if predicates.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", predicates.join(" AND "))
            };
            let sql = format!(
                "SELECT id, email, display_name, role, disabled, deleted_at, is_primary, permissions
                 FROM users{where_clause} ORDER BY email ASC"
            );
            match s.db.query(&sql, &params).await {
                Ok(rows) => {
                    let accounts = rows.iter().map(|row| serde_json::json!({
                        "id": row.text("id").unwrap_or_default(),
                        "email": row.text("email").unwrap_or_default(),
                        "display_name": row.text("display_name").unwrap_or_default(),
                        "role": row.text("role").unwrap_or_default(),
                        "disabled": row.bool("disabled").unwrap_or(false),
                        "deleted": row.opt_i64("deleted_at").unwrap_or(None).is_some(),
                        "is_primary": row.bool("is_primary").unwrap_or(false),
                        "permissions": row.opt_text("permissions").unwrap_or(None).unwrap_or_default(),
                    })).collect::<Vec<_>>();
                    Json(serde_json::json!({ "accounts": accounts })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/accounts/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s.db.query_one(
                "SELECT id, email, display_name, role, disabled, deleted_at, is_primary, permissions, reset_email
                 FROM users WHERE id = ?",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(Some(row)) => Json(serde_json::json!({
                    "account": {
                        "id": row.text("id").unwrap_or_default(),
                        "email": row.text("email").unwrap_or_default(),
                        "display_name": row.text("display_name").unwrap_or_default(),
                        "role": row.text("role").unwrap_or_default(),
                        "disabled": row.bool("disabled").unwrap_or(false),
                        "deleted": row.opt_i64("deleted_at").unwrap_or(None).is_some(),
                        "is_primary": row.bool("is_primary").unwrap_or(false),
                        "permissions": row.opt_text("permissions").unwrap_or(None).unwrap_or_default(),
                        "reset_email": row.opt_text("reset_email").unwrap_or(None),
                    }
                })).into_response(),
                Ok(None) => ForgeError::NotFound("account not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/accounts/:id/profile", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: AdminAccountProfileInput = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("profile", "invalid account profile"),
            };
            if input.display_name.trim().is_empty()
                || input.display_name.len() > 120
                || !wasi_forge::validation::is_valid_email(&input.email)
                || !matches!(input.role.as_str(), "admin" | "member")
            {
                return settings_validation_response("profile", "check name, email and role");
            }
            let primary = match s.db.query_one(
                "SELECT is_primary FROM users WHERE id = ? AND deleted_at IS NULL",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(Some(row)) => row.bool("is_primary").unwrap_or(false),
                Ok(None) => return ForgeError::NotFound("account not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            if primary && input.role != "admin" {
                return settings_validation_response("role", "transfer primary admin status first");
            }
            match s.db.execute(
                "UPDATE users SET display_name = ?, email = ?, role = ? WHERE id = ? AND deleted_at IS NULL",
                &[
                    wasi_forge::db::SqlValue::from(input.display_name.trim()),
                    wasi_forge::db::SqlValue::from(input.email.trim().to_ascii_lowercase()),
                    wasi_forge::db::SqlValue::from(input.role.as_str()),
                    wasi_forge::db::SqlValue::from(id.as_str()),
                ],
            ).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&actor.id), "admin.account.profile.update", Some(("user", &id)), serde_json::json!({})).await;
                    Json(serde_json::json!({ "updated": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/accounts/:id/status", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: AdminAccountStatusInput = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("status", "invalid status"),
            };
            let row = match s
                .db
                .query_one(
                    "SELECT is_primary, deleted_at FROM users WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return ForgeError::NotFound("account not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            if row.opt_i64("deleted_at").unwrap_or(None).is_some() {
                return ForgeError::NotFound("account not found".to_owned()).into_response();
            }
            if input.disabled && row.bool("is_primary").unwrap_or(false) {
                return settings_validation_response(
                    "disabled",
                    "transfer primary admin status first",
                );
            }
            if let Err(error) =
                s.db.execute(
                    "UPDATE users SET disabled = ? WHERE id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(input.disabled),
                        wasi_forge::db::SqlValue::from(id.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            if input.disabled {
                let _ =
                    s.db.execute(
                        "DELETE FROM sessions WHERE user_id = ?",
                        &[wasi_forge::db::SqlValue::from(id.as_str())],
                    )
                    .await;
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.account.status.update",
                Some(("user", &id)),
                serde_json::json!({ "disabled": input.disabled }),
            )
            .await;
            Json(serde_json::json!({ "disabled": input.disabled })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/accounts/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            if actor.id == id { return settings_validation_response("account", "cannot delete your own account"); }
            let deleted = match s.db.execute(
                "UPDATE users SET deleted_at = ?, disabled = TRUE WHERE id = ? AND is_primary = FALSE AND deleted_at IS NULL",
                &[wasi_forge::db::SqlValue::from(s.clock.now_unix()), wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(count) => count > 0,
                Err(error) => return error.into_response(),
            };
            if !deleted { return ForgeError::NotFound("account not found or protected".to_owned()).into_response(); }
            let _ = s.db.execute("DELETE FROM sessions WHERE user_id = ?", &[wasi_forge::db::SqlValue::from(id.as_str())]).await;
            audit_request(&s, &req, Some(&actor.id), "admin.account.delete", Some(("user", &id)), serde_json::json!({})).await;
            Json(serde_json::json!({ "deleted": true })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/accounts/:id/restore", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            match s.db.execute("UPDATE users SET deleted_at = NULL, disabled = FALSE WHERE id = ? AND deleted_at IS NOT NULL", &[wasi_forge::db::SqlValue::from(id.as_str())]).await {
                Ok(0) => return ForgeError::NotFound("deleted account not found".to_owned()).into_response(),
                Ok(_) => {}
                Err(error) => return error.into_response(),
            }
            audit_request(&s, &req, Some(&actor.id), "admin.account.restore", Some(("user", &id)), serde_json::json!({})).await;
            Json(serde_json::json!({ "restored": true })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/accounts/:id/password", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: AdminAccountPasswordInput = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("password", "invalid password"),
            };
            if input.password.len() < MIN_PASSWORD_LEN {
                return settings_validation_response(
                    "password",
                    "must contain at least 12 characters",
                );
            }
            let hash = match password::hash_password(&input.password, 10) {
                Ok(hash) => hash,
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .execute(
                    "UPDATE users SET password_hash = ? WHERE id = ? AND deleted_at IS NULL",
                    &[
                        wasi_forge::db::SqlValue::from(hash.as_str()),
                        wasi_forge::db::SqlValue::from(id.as_str()),
                    ],
                )
                .await
            {
                Ok(0) => {
                    return ForgeError::NotFound("account not found".to_owned()).into_response();
                }
                Ok(_) => {}
                Err(error) => return error.into_response(),
            }
            let _ =
                s.db.execute(
                    "DELETE FROM sessions WHERE user_id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await;
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.account.password.reset",
                Some(("user", &id)),
                serde_json::json!({}),
            )
            .await;
            Json(serde_json::json!({ "reset": true })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/accounts/:id/permissions", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: AdminAccountPermissionsInput = match req.json() {
                Ok(input) => input,
                Err(_) => {
                    return settings_validation_response("permissions", "invalid permissions");
                }
            };
            let allowed = [
                "manage_users",
                "manage_domains",
                "manage_mailboxes",
                "manage_routing",
                "manage_spam",
                "manage_webhooks",
                "manage_backups",
                "manage_agent",
            ];
            if input
                .permissions
                .iter()
                .any(|permission| !allowed.contains(&permission.as_str()))
            {
                return settings_validation_response(
                    "permissions",
                    "contains an unknown permission",
                );
            }
            let permissions = input
                .permissions
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(",");
            match s
                .db
                .execute(
                    "UPDATE users SET permissions = ? WHERE id = ? AND deleted_at IS NULL",
                    &[
                        wasi_forge::db::SqlValue::from(permissions.as_str()),
                        wasi_forge::db::SqlValue::from(id.as_str()),
                    ],
                )
                .await
            {
                Ok(0) => {
                    return ForgeError::NotFound("account not found".to_owned()).into_response();
                }
                Ok(_) => {}
                Err(error) => return error.into_response(),
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.account.permissions.update",
                Some(("user", &id)),
                serde_json::json!({ "permissions": permissions }),
            )
            .await;
            Json(serde_json::json!({ "permissions": permissions })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/accounts/:id/mailboxes", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await { return error.into_response(); }
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            match s.db.query(
                "SELECT m.id, m.address, mm.permission FROM mailbox_members mm JOIN mailboxes m ON m.id = mm.mailbox_id WHERE mm.user_id = ? ORDER BY m.address",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(rows) => Json(serde_json::json!({ "mailboxes": rows.iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "address": row.text("address").unwrap_or_default(),
                    "permission": row.text("permission").unwrap_or_default(),
                })).collect::<Vec<_>>() })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/accounts/:id/mailboxes", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: AdminAccountMailboxInput = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("mailbox_id", "is required"),
            };
            let grant = GrantAccessInput {
                user_id: id.clone(),
                permission: input.permission,
            };
            match grant_mailbox_access(
                s.db.as_ref(),
                &actor,
                &input.mailbox_id,
                &grant,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(()) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "admin.account.mailbox.grant",
                        Some(("user", &id)),
                        serde_json::json!({ "mailbox_id": input.mailbox_id }),
                    )
                    .await;
                    Json(serde_json::json!({ "granted": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete(
        "/api/admin/accounts/:id/mailboxes/:mailbox_id",
        move |req| {
            let s = Arc::clone(&s);
            async move {
                let actor = match authenticate_admin(&s, &req).await {
                    Ok(user) => user,
                    Err(error) => return error.into_response(),
                };
                let id = match req.path_params().require("id") {
                    Ok(id) => id.to_owned(),
                    Err(error) => return error.into_response(),
                };
                let mailbox_id = match req.path_params().require("mailbox_id") {
                    Ok(id) => id.to_owned(),
                    Err(error) => return error.into_response(),
                };
                match revoke_mailbox_access(s.db.as_ref(), &actor, &mailbox_id, &id).await {
                    Ok(true) => {
                        audit_request(
                            &s,
                            &req,
                            Some(&actor.id),
                            "admin.account.mailbox.revoke",
                            Some(("user", &id)),
                            serde_json::json!({ "mailbox_id": mailbox_id }),
                        )
                        .await;
                        Json(serde_json::json!({ "revoked": true })).into_response()
                    }
                    Ok(false) => {
                        ForgeError::NotFound("mailbox access not found".to_owned()).into_response()
                    }
                    Err(error) => error.into_response(),
                }
            }
        },
    )?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/accounts/primary", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let input: AdminPrimaryTransferInput = match req.json() { Ok(input) => input, Err(_) => return settings_validation_response("user_id", "is required") };
            let primary = match s.db.query_one("SELECT is_primary FROM users WHERE id = ?", &[wasi_forge::db::SqlValue::from(actor.id.as_str())]).await {
                Ok(Some(row)) => row.bool("is_primary").unwrap_or(false),
                Ok(None) => false,
                Err(error) => return error.into_response(),
            };
            if !primary { return ForgeError::Forbidden("only the primary admin may transfer ownership".to_owned()).into_response(); }
            let target = match s.db.query_one("SELECT id FROM users WHERE id = ? AND role = 'admin' AND disabled = FALSE AND deleted_at IS NULL", &[wasi_forge::db::SqlValue::from(input.user_id.as_str())]).await {
                Ok(Some(row)) => row,
                Ok(None) => return settings_validation_response("user_id", "must be an active administrator"),
                Err(error) => return error.into_response(),
            };
            let target_id = target.text("id").unwrap_or_default();
            if let Err(error) = s.db.execute("UPDATE users SET is_primary = FALSE WHERE id = ?", &[wasi_forge::db::SqlValue::from(actor.id.as_str())]).await { return error.into_response(); }
            if let Err(error) = s.db.execute("UPDATE users SET is_primary = TRUE WHERE id = ?", &[wasi_forge::db::SqlValue::from(target_id.as_str())]).await { return error.into_response(); }
            audit_request(&s, &req, Some(&actor.id), "admin.account.primary.transfer", Some(("user", &target_id)), serde_json::json!({})).await;
            Json(serde_json::json!({ "transferred": true, "user_id": target_id })).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/mailboxes", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await { return error.into_response(); }
            match s.db.query(
                "SELECT m.id, m.address, m.display_name, m.domain_id, m.is_shared, m.catch_all,
                        owner.id AS owner_id, owner.email AS owner_email
             FROM mailboxes m
             LEFT JOIN (
                SELECT mm.mailbox_id, MIN(mm.user_id) AS user_id FROM mailbox_members mm
                JOIN users active_owner ON active_owner.id = mm.user_id AND active_owner.deleted_at IS NULL
                WHERE mm.permission = 'full_access' GROUP BY mm.mailbox_id
             ) mm ON mm.mailbox_id = m.id
                 LEFT JOIN users owner ON owner.id = mm.user_id AND owner.deleted_at IS NULL
                 ORDER BY m.address",
                &[],
            ).await {
                Ok(rows) => Json(serde_json::json!({ "mailboxes": rows.iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "address": row.text("address").unwrap_or_default(),
                    "display_name": row.text("display_name").unwrap_or_default(),
                    "domain_id": row.text("domain_id").unwrap_or_default(),
                    "is_shared": row.bool("is_shared").unwrap_or(false),
                    "catch_all": row.bool("catch_all").unwrap_or(false),
                    "owner_id": row.opt_text("owner_id").unwrap_or(None),
                    "owner_email": row.opt_text("owner_email").unwrap_or(None),
                })).collect::<Vec<_>>() })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/mailboxes/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await { return error.into_response(); }
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let Some(mailbox) = (match s.db.query_one(
                "SELECT id, address, display_name, domain_id, is_shared, catch_all FROM mailboxes WHERE id = ?",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await { Ok(row) => row, Err(error) => return error.into_response() }) else {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            };
            let aliases = match s.db.query(
                "SELECT id, address, display_name FROM mailbox_aliases WHERE mailbox_id = ? ORDER BY address",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await { Ok(rows) => rows, Err(error) => return error.into_response() };
            let members = match s.db.query(
                "SELECT u.id AS user_id, u.email, mm.permission FROM mailbox_members mm
                 JOIN users u ON u.id = mm.user_id WHERE mm.mailbox_id = ? AND u.deleted_at IS NULL
                 ORDER BY u.email",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await { Ok(rows) => rows, Err(error) => return error.into_response() };
            Json(serde_json::json!({
                "mailbox": {
                    "id": mailbox.text("id").unwrap_or_default(),
                    "address": mailbox.text("address").unwrap_or_default(),
                    "display_name": mailbox.text("display_name").unwrap_or_default(),
                    "domain_id": mailbox.text("domain_id").unwrap_or_default(),
                    "is_shared": mailbox.bool("is_shared").unwrap_or(false),
                    "catch_all": mailbox.bool("catch_all").unwrap_or(false),
                },
                "aliases": aliases.iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "address": row.text("address").unwrap_or_default(),
                    "display_name": row.text("display_name").unwrap_or_default(),
                })).collect::<Vec<_>>(),
                "members": members.iter().map(|row| serde_json::json!({
                    "user_id": row.text("user_id").unwrap_or_default(),
                    "email": row.text("email").unwrap_or_default(),
                    "permission": row.text("permission").unwrap_or_default(),
                })).collect::<Vec<_>>(),
            })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/mailboxes", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: AdminMailboxCreateInput = match req.json() {
                Ok(input) => input,
                Err(_) => {
                    return settings_validation_response("mailbox", "invalid mailbox request");
                }
            };
            let local = input.local_part.trim().to_ascii_lowercase();
            if local.is_empty()
                || local.len() > 64
                || !local.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+')
                })
            {
                return settings_validation_response(
                    "local_part",
                    "use letters, numbers, dots, plus, underscore or hyphen",
                );
            }
            let Some(domain) = (match s
                .db
                .query_one(
                    "SELECT name FROM domains WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(input.domain_id.as_str())],
                )
                .await
            {
                Ok(row) => row,
                Err(error) => return error.into_response(),
            }) else {
                return settings_validation_response("domain_id", "domain not found");
            };
            let domain_name = match domain.text("name") {
                Ok(name) => name.to_ascii_lowercase(),
                Err(error) => return error.into_response(),
            };
            let address = format!("{local}@{domain_name}");
            if !wasi_forge::validation::is_valid_email(&address)
                || input.display_name.trim().is_empty()
            {
                return settings_validation_response(
                    "mailbox",
                    "valid address and display name are required",
                );
            }
            match s
                .db
                .query_one(
                    "SELECT id FROM mailboxes WHERE lower(address) = ?
                 UNION ALL SELECT id FROM mailbox_aliases WHERE lower(address) = ? LIMIT 1",
                    &[
                        wasi_forge::db::SqlValue::from(address.as_str()),
                        wasi_forge::db::SqlValue::from(address.as_str()),
                    ],
                )
                .await
            {
                Ok(Some(_)) => {
                    return settings_validation_response(
                        "local_part",
                        "mailbox address is already in use",
                    );
                }
                Ok(None) => {}
                Err(error) => return error.into_response(),
            }
            let owner = match s
                .db
                .query_one(
                    "SELECT id, display_name FROM users WHERE id = ? AND deleted_at IS NULL",
                    &[wasi_forge::db::SqlValue::from(input.owner_id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return settings_validation_response("owner_id", "active account not found");
                }
                Err(error) => return error.into_response(),
            };
            let owner_id = owner.text("id").unwrap_or_default();
            let owner_name = owner.text("display_name").unwrap_or_default();
            let name = if input.display_name.trim().is_empty() {
                owner_name
            } else {
                input.display_name.trim().to_owned()
            };
            let id = match create_mailbox_record(&s, &input.domain_id, &address, &name, &owner_id)
                .await
            {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            if let Err(error) = sync_cloudflare_address(&s, &address, true).await {
                let _ =
                    s.db.execute(
                        "DELETE FROM mailboxes WHERE id = ?",
                        &[wasi_forge::db::SqlValue::from(id.as_str())],
                    )
                    .await;
                return error.into_response();
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.mailbox.create",
                Some(("mailbox", &id)),
                serde_json::json!({ "address": address, "owner_id": owner_id }),
            )
            .await;
            let mut response =
                Json(serde_json::json!({ "id": id, "address": address })).into_response();
            *response.status_mut() = StatusCode::CREATED;
            response
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/mailboxes/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: AdminMailboxDeleteInput = match req.json() {
                Ok(input) => input,
                Err(_) => {
                    return settings_validation_response(
                        "confirm_address",
                        "type the full mailbox address to confirm",
                    );
                }
            };
            let Some(row) = (match s
                .db
                .query_one(
                    "SELECT address, domain_id, catch_all FROM mailboxes WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(row) => row,
                Err(error) => return error.into_response(),
            }) else {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            };
            let address = row.text("address").unwrap_or_default();
            if !input.confirm_address.trim().eq_ignore_ascii_case(&address) {
                return settings_validation_response("confirm_address", "address does not match");
            }
            if let Err(error) = sync_cloudflare_address(&s, &address, false).await {
                return error.into_response();
            }
            let aliases = match s
                .db
                .query(
                    "SELECT address FROM mailbox_aliases WHERE mailbox_id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(aliases) => aliases,
                Err(error) => return error.into_response(),
            };
            for alias in aliases {
                let address = alias.text("address").unwrap_or_default();
                if let Err(error) = sync_cloudflare_address(&s, &address, false).await {
                    return error.into_response();
                }
            }
            if row.bool("catch_all").unwrap_or(false)
                && let Err(error) =
                    sync_cloudflare_catch_all(&s, &row.text("domain_id").unwrap_or_default(), false)
                        .await
            {
                return error.into_response();
            }
            match s
                .db
                .execute(
                    "DELETE FROM mailboxes WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(0) => {
                    return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
                }
                Ok(_) => {}
                Err(error) => return error.into_response(),
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.mailbox.delete",
                Some(("mailbox", &id)),
                serde_json::json!({ "address": address }),
            )
            .await;
            Json(serde_json::json!({ "deleted": true })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/mailboxes/:id/catch-all", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: AdminMailboxCatchAllInput = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("enabled", "must be a boolean"),
            };
            let Some(row) = (match s
                .db
                .query_one(
                    "SELECT domain_id FROM mailboxes WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(row) => row,
                Err(error) => return error.into_response(),
            }) else {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            };
            let domain_id = row.text("domain_id").unwrap_or_default();
            if input.enabled
                && let Err(error) =
                    s.db.execute(
                        "UPDATE mailboxes SET catch_all = FALSE WHERE domain_id = ?",
                        &[wasi_forge::db::SqlValue::from(domain_id.as_str())],
                    )
                    .await
            {
                return error.into_response();
            }
            if let Err(error) =
                s.db.execute(
                    "UPDATE mailboxes SET catch_all = ? WHERE id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(input.enabled),
                        wasi_forge::db::SqlValue::from(id.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            if let Err(error) = sync_cloudflare_catch_all(&s, &domain_id, input.enabled).await {
                return error.into_response();
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.mailbox.catch_all.update",
                Some(("mailbox", &id)),
                serde_json::json!({ "enabled": input.enabled }),
            )
            .await;
            Json(serde_json::json!({ "catch_all": input.enabled })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/mailboxes/:id/aliases", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let input: AdminMailboxAliasInput = match req.json() { Ok(input) => input, Err(_) => return settings_validation_response("address", "invalid alias") };
            let address = input.address.trim().to_ascii_lowercase();
            if !wasi_forge::validation::is_valid_email(&address) { return settings_validation_response("address", "invalid alias address"); }
            match s.db.query_one(
                "SELECT id FROM mailboxes WHERE lower(address) = ?
                 UNION ALL SELECT id FROM mailbox_aliases WHERE lower(address) = ? LIMIT 1",
                &[wasi_forge::db::SqlValue::from(address.as_str()), wasi_forge::db::SqlValue::from(address.as_str())],
            ).await {
                Ok(Some(_)) => return settings_validation_response("address", "address is already in use"),
                Ok(None) => {}
                Err(error) => return error.into_response(),
            }
            match s.db.query_one("SELECT id FROM mailboxes WHERE id = ?", &[wasi_forge::db::SqlValue::from(id.as_str())]).await {
                Ok(Some(_)) => {}
                Ok(None) => return ForgeError::NotFound("mailbox not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            }
            let alias_id = match password::generate_opaque_token("alias") { Ok(id) => id, Err(error) => return error.into_response() };
            if let Err(error) = s.db.execute(
                "INSERT INTO mailbox_aliases (id, mailbox_id, address, display_name, created_at) VALUES (?, ?, ?, ?, ?)",
                &[wasi_forge::db::SqlValue::from(alias_id.as_str()), wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(address.as_str()), wasi_forge::db::SqlValue::from(input.display_name.trim()), wasi_forge::db::SqlValue::from(s.clock.now_unix())],
            ).await { return error.into_response(); }
            if let Err(error) = sync_cloudflare_address(&s, &address, true).await {
                let _ = s.db.execute(
                    "DELETE FROM mailbox_aliases WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(alias_id.as_str())],
                ).await;
                return error.into_response();
            }
            audit_request(&s, &req, Some(&actor.id), "admin.mailbox.alias.create", Some(("mailbox", &id)), serde_json::json!({ "address": address })).await;
            Json(serde_json::json!({ "id": alias_id, "address": address })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/mailboxes/:id/aliases/:alias_id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let alias_id = match req.path_params().require("alias_id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let Some(alias) = (match s
                .db
                .query_one(
                    "SELECT address FROM mailbox_aliases WHERE id = ? AND mailbox_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(alias_id.as_str()),
                        wasi_forge::db::SqlValue::from(id.as_str()),
                    ],
                )
                .await
            {
                Ok(alias) => alias,
                Err(error) => return error.into_response(),
            }) else {
                return ForgeError::NotFound("alias not found".to_owned()).into_response();
            };
            let address = alias.text("address").unwrap_or_default();
            if let Err(error) = sync_cloudflare_address(&s, &address, false).await {
                return error.into_response();
            }
            match s
                .db
                .execute(
                    "DELETE FROM mailbox_aliases WHERE id = ? AND mailbox_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(alias_id.as_str()),
                        wasi_forge::db::SqlValue::from(id.as_str()),
                    ],
                )
                .await
            {
                Ok(0) => return ForgeError::NotFound("alias not found".to_owned()).into_response(),
                Ok(_) => {}
                Err(error) => return error.into_response(),
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.mailbox.alias.delete",
                Some(("mailbox", &id)),
                serde_json::json!({ "alias_id": alias_id }),
            )
            .await;
            Json(serde_json::json!({ "deleted": true })).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/routing/rules", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let requested = req
                .query::<HashMap<String, String>>()
                .ok()
                .and_then(|query| query.get("domain_id").cloned())
                .filter(|id| !id.is_empty());
            let domain_id = match requested {
                Some(id) => id,
                None => match crate::admin::primary_domain_id(s.db.as_ref()).await {
                    Ok(id) => id.unwrap_or_default(),
                    Err(error) => return error.into_response(),
                },
            };
            match s
                .db
                .query(
                    "SELECT id, domain_id, phase, match_field, match_value, action, action_value,
                        mailbox_id, priority, enabled, created_at
                 FROM routing_rules WHERE domain_id = ?
                 ORDER BY CASE phase WHEN 'reject' THEN 0 ELSE 1 END,
                          priority DESC, created_at ASC, id ASC",
                    &[wasi_forge::db::SqlValue::from(domain_id.as_str())],
                )
                .await
            {
                Ok(rows) => Json(
                    serde_json::json!({ "rules": rows.iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "domain_id": row.text("domain_id").unwrap_or_default(),
                    "phase": row.text("phase").unwrap_or_default(),
                    "match_field": row.text("match_field").unwrap_or_default(),
                    "match_value": row.text("match_value").unwrap_or_default(),
                    "action": row.text("action").unwrap_or_default(),
                    "action_value": row.opt_text("action_value").unwrap_or(None),
                    "mailbox_id": row.opt_text("mailbox_id").unwrap_or(None),
                    "priority": row.i64("priority").unwrap_or_default(),
                    "enabled": row.bool("enabled").unwrap_or(false),
                    "created_at": row.i64("created_at").unwrap_or_default(),
                })).collect::<Vec<_>>() }),
                )
                .into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/routing/rules", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let input: AdminRoutingRuleInput = match req.json() { Ok(input) => input, Err(_) => return settings_validation_response("rule", "invalid routing rule") };
            if !matches!(input.phase.as_str(), "reject" | "fallback")
                || !matches!(input.match_field.as_str(), "sender" | "recipient")
                || input.match_value.trim().is_empty()
                || input.match_value.len() > 255
                || (input.phase == "reject" && input.action != "reject")
                || (input.phase == "fallback" && !matches!(input.action.as_str(), "forward" | "store"))
                || (input.action == "forward" && input.action_value.as_deref().is_none_or(|to| !wasi_forge::validation::is_valid_email(to)))
                || (input.action == "store" && input.mailbox_id.is_none())
            {
                return settings_validation_response("rule", "invalid phase, match pattern or action");
            }
            if s.db.query_one("SELECT id FROM domains WHERE id = ?", &[wasi_forge::db::SqlValue::from(input.domain_id.as_str())]).await.ok().flatten().is_none() {
                return settings_validation_response("domain_id", "domain not found");
            }
            if let Some(mailbox_id) = input.mailbox_id.as_deref()
                && s.db.query_one("SELECT id FROM mailboxes WHERE id = ? AND domain_id = ?", &[
                    wasi_forge::db::SqlValue::from(mailbox_id),
                    wasi_forge::db::SqlValue::from(input.domain_id.as_str()),
                ]).await.ok().flatten().is_none()
            {
                return settings_validation_response("mailbox_id", "mailbox must belong to this domain");
            }
            let id = match password::generate_opaque_token("route") { Ok(id) => id, Err(error) => return error.into_response() };
            let created_at = match s.db.query_one(
                "SELECT COALESCE(MAX(created_at), 0) AS latest FROM routing_rules WHERE domain_id = ?",
                &[wasi_forge::db::SqlValue::from(input.domain_id.as_str())],
            ).await {
                Ok(Some(row)) => row.i64("latest").unwrap_or(0).saturating_add(1).max(s.clock.now_unix()),
                Ok(None) => s.clock.now_unix(),
                Err(error) => return error.into_response(),
            };
            if let Err(error) = s.db.execute(
                "INSERT INTO routing_rules
                 (id, domain_id, mailbox_id, match_field, match_value, action, action_value, priority, enabled, phase, created_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(input.domain_id.as_str()),
                    wasi_forge::db::SqlValue::from(input.mailbox_id.as_deref()),
                    wasi_forge::db::SqlValue::from(input.match_field.as_str()),
                    wasi_forge::db::SqlValue::from(input.match_value.trim()),
                    wasi_forge::db::SqlValue::from(input.action.as_str()),
                    wasi_forge::db::SqlValue::from(input.action_value.as_deref()),
                    wasi_forge::db::SqlValue::from(input.priority),
                    wasi_forge::db::SqlValue::from(input.enabled),
                    wasi_forge::db::SqlValue::from(input.phase.as_str()),
                    wasi_forge::db::SqlValue::from(created_at),
                ],
            ).await { return error.into_response(); }
            audit_request(&s, &req, Some(&actor.id), "admin.routing.rule.create", Some(("routing_rule", &id)), serde_json::json!({ "phase": input.phase, "action": input.action })).await;
            Json(serde_json::json!({ "id": id })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/routing/rules/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .execute(
                    "DELETE FROM routing_rules WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(0) => {
                    return ForgeError::NotFound("routing rule not found".to_owned())
                        .into_response();
                }
                Ok(_) => {}
                Err(error) => return error.into_response(),
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.routing.rule.delete",
                Some(("routing_rule", &id)),
                serde_json::json!({}),
            )
            .await;
            Json(serde_json::json!({ "deleted": true })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/routing/test", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let input: AdminRoutingTestInput = match req.json() {
                Ok(input) => input,
                Err(_) => {
                    return settings_validation_response(
                        "routing_test",
                        "from and to are required",
                    );
                }
            };
            if !wasi_forge::validation::is_valid_email(&input.from)
                || !wasi_forge::validation::is_valid_email(&input.to)
            {
                return settings_validation_response(
                    "routing_test",
                    "from and to must be valid email addresses",
                );
            }
            match crate::routing::evaluate(s.db.as_ref(), &input.from, &input.to).await {
                Ok(decision) => Json(decision).into_response(),
                Err(error) => error.into_response(),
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
                    ForgeError::NotFound("access grant not found".to_owned()).into_response()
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

    // Domain CRUD and provider diagnostics.
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/domains", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            match s.db.query(
                "SELECT id, name, sending_provider, receiving_provider, dns_mode, status, created_at FROM domains ORDER BY name",
                &[],
            ).await {
                Ok(rows) => {
                    let mut domains = Vec::with_capacity(rows.len());
                    for row in rows {
                        let id = row.text("id").unwrap_or_default();
                        let dns = domain_dns_status(&s, &id).await.ok();
                        let passing = dns
                            .as_ref()
                            .and_then(|value| value.get("records"))
                            .and_then(serde_json::Value::as_array)
                            .map(|records| records.iter().filter(|record| record["status"] == "pass").count())
                            .unwrap_or_default();
                        let health_status = if passing == 5 { "ok" } else if passing == 0 { "bad" } else { "warn" };
                        domains.push(serde_json::json!({
                            "id":id,
                            "name":row.text("name").unwrap_or_default(),
                            "sending_provider":row.text("sending_provider").unwrap_or_default(),
                            "receiving_provider":row.text("receiving_provider").unwrap_or_default(),
                            "dns_mode":row.text("dns_mode").unwrap_or_default(),
                            "status":row.text("status").unwrap_or_default(),
                            "created_at":row.i64("created_at").unwrap_or_default(),
                            "dns_health":format!("{passing}/5"),
                            "dns_health_status":health_status
                        }));
                    }
                    Json(serde_json::json!({ "domains": domains })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/admin/domains", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let input: CreateDomainInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let dns_mode = input.dns_mode.unwrap_or_else(|| "manual".to_owned());
            let domain = match create_domain_record(&s, &input.name, &dns_mode).await {
                Ok(domain) => domain,
                Err(error) => return error.into_response(),
            };
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.domain.create",
                Some(("domain", &domain.id)),
                serde_json::json!({ "name": domain.name.clone() }),
            )
            .await;
            Json(serde_json::json!({
                "id": domain.id,
                "name": domain.name,
                "sending_provider": "none",
                "receiving_provider": "none",
                "dns_mode": domain.dns_mode,
                "status": "pending"
            }))
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/domains/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s.db.query_one(
                "SELECT id, name, sending_provider, receiving_provider, dns_mode, status, created_at FROM domains WHERE id = ?",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(Some(row)) => match domain_provider_settings(&s, &id).await {
                    Ok(providers) => Json(serde_json::json!({"domain":{
                        "id":row.text("id").unwrap_or_default(),"name":row.text("name").unwrap_or_default(),
                        "sending_provider":row.text("sending_provider").unwrap_or_default(),
                        "receiving_provider":row.text("receiving_provider").unwrap_or_default(),
                        "dns_mode":row.text("dns_mode").unwrap_or_default(),"status":row.text("status").unwrap_or_default()
                    },"providers":providers})).into_response(),
                    Err(error) => error.into_response(),
                },
                Ok(None) => ForgeError::NotFound("domain not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/admin/domains/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: UpdateDomainInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let name = match validate_domain_name(&input.name) {
                Ok(name) => name,
                Err(error) => return error.into_response(),
            };
            if !matches!(input.dns_mode.as_str(), "manual" | "cloudflare") {
                return ForgeError::BadRequest("dns_mode must be manual or cloudflare".to_owned())
                    .into_response();
            }
            let exists =
                s.db.query_one(
                    "SELECT id FROM domains WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await;
            if matches!(exists, Ok(None)) {
                return ForgeError::NotFound("domain not found".to_owned()).into_response();
            }
            if let Err(error) = exists {
                return error.into_response();
            }
            if let Err(error) =
                s.db.execute(
                    "UPDATE domains SET name = ?, dns_mode = ? WHERE id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(name.as_str()),
                        wasi_forge::db::SqlValue::from(input.dns_mode.as_str()),
                        wasi_forge::db::SqlValue::from(id.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            if let Err(error) = invalidate_dns_status(&s, &id) {
                return error.into_response();
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.domain.update",
                Some(("domain", &id)),
                serde_json::json!({"name":name,"dns_mode":input.dns_mode}),
            )
            .await;
            Json(serde_json::json!({"id":id,"name":name,"dns_mode":input.dns_mode})).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/domains/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let Some(domain) = (match s
                .db
                .query_one(
                    "SELECT name FROM domains WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(domain) => domain,
                Err(error) => return error.into_response(),
            }) else {
                return ForgeError::NotFound("domain not found".to_owned()).into_response();
            };
            let mailboxes = match s
                .db
                .query_one(
                    "SELECT COUNT(*) AS count FROM mailboxes WHERE domain_id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(row) => row
                    .and_then(|row| row.i64("count").ok())
                    .unwrap_or_default(),
                Err(error) => return error.into_response(),
            };
            if mailboxes > 0 {
                return ForgeError::Conflict(
                    "remove domain mailboxes before deleting this domain".to_owned(),
                )
                .into_response();
            }
            if let Err(error) =
                s.db.execute(
                    "DELETE FROM domains WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                return error.into_response();
            }
            if let Err(error) = invalidate_dns_status(&s, &id) {
                return error.into_response();
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.domain.delete",
                Some(("domain", &id)),
                serde_json::json!({"name":domain.text("name").unwrap_or_default()}),
            )
            .await;
            Json(serde_json::json!({"deleted":true})).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/domains/:id/dns", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match domain_dns_status(&s, &id).await {
                Ok(status) => Json(status).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/domains/:id/cloudflare/status", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let (api, zone) = match cloudflare_api_for_domain(&s, &id).await {
                Ok(value) => value,
                Err(error) => return error.into_response(),
            };
            let email_routing = match api.email_routing_status(&zone.id).await {
                Ok(status) => status,
                Err(crate::cloudflare_api::CloudflareApiError::NotFound) => {
                    crate::cloudflare_api::EmailRoutingStatus {
                        enabled: false,
                        status: "disabled".to_owned(),
                    }
                }
                Err(error) => return cloudflare_api_error(error).into_response(),
            };
            Json(serde_json::json!({"zone":zone,"email_routing":email_routing})).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post(
        "/api/admin/domains/:id/cloudflare/dns-preview",
        move |req| {
            let s = Arc::clone(&s);
            async move {
                if let Err(error) = authenticate_admin(&s, &req).await {
                    return error.into_response();
                }
                let id = match req.path_params().require("id") {
                    Ok(id) => id.to_owned(),
                    Err(error) => return error.into_response(),
                };
                let (api, zone) = match cloudflare_api_for_domain(&s, &id).await {
                    Ok(value) => value,
                    Err(error) => return error.into_response(),
                };
                match cloudflare_dns_plan(&s, &id, &api, &zone.id).await {
                    Ok(changes) => {
                        Json(serde_json::json!({"zone":zone,"changes":changes})).into_response()
                    }
                    Err(error) => error.into_response(),
                }
            }
        },
    )?;

    let s = Arc::clone(&state);
    let router = router.post("/api/admin/domains/:id/cloudflare/apply-dns", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: CloudflareDnsApplyInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            if !input.confirm {
                return ForgeError::BadRequest(
                    "DNS changes require explicit confirmation".to_owned(),
                )
                .into_response();
            }
            let (api, zone) = match cloudflare_api_for_domain(&s, &id).await {
                Ok(value) => value,
                Err(error) => return error.into_response(),
            };
            let changes = match cloudflare_dns_plan(&s, &id, &api, &zone.id).await {
                Ok(changes) => changes,
                Err(error) => return error.into_response(),
            };
            for change in &changes {
                let record = crate::cloudflare_api::DnsRecord {
                    id: change.record_id.clone().unwrap_or_default(),
                    record_type: change.record_type.clone(),
                    name: change.name.clone(),
                    content: change.expected.clone(),
                    ttl: 1,
                    proxied: false,
                    priority: (change.record_type == "MX").then_some(10),
                };
                let result = if change.action == "update" {
                    api.update_dns_record(
                        &zone.id,
                        change.record_id.as_deref().unwrap_or_default(),
                        &record,
                    )
                    .await
                    .map(|_| ())
                } else {
                    api.create_dns_record(&zone.id, &record).await.map(|_| ())
                };
                if let Err(error) = result {
                    return cloudflare_api_error(error).into_response();
                }
            }
            if let Err(error) = invalidate_dns_status(&s, &id) {
                return error.into_response();
            }
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.domain.cloudflare_dns.apply",
                Some(("domain", &id)),
                serde_json::json!({"changes":changes.len(),"zone_id":zone.id}),
            )
            .await;
            Json(serde_json::json!({"applied":changes.len(),"changes":changes})).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post(
        "/api/admin/domains/:id/cloudflare/email-routing/enable",
        move |req| {
            let s = Arc::clone(&s);
            async move {
                let actor = match authenticate_admin(&s, &req).await {
                    Ok(actor) => actor,
                    Err(error) => return error.into_response(),
                };
                let id = match req.path_params().require("id") {
                    Ok(id) => id.to_owned(),
                    Err(error) => return error.into_response(),
                };
                let (api, zone) = match cloudflare_api_for_domain(&s, &id).await {
                    Ok(value) => value,
                    Err(error) => return error.into_response(),
                };
                if let Err(error) = api.enable_email_routing(&zone.id).await {
                    return cloudflare_api_error(error).into_response();
                }
                audit_request(
                    &s,
                    &req,
                    Some(&actor.id),
                    "admin.domain.cloudflare_email_routing.enable",
                    Some(("domain", &id)),
                    serde_json::json!({"zone_id":zone.id}),
                )
                .await;
                Json(serde_json::json!({"enabled":true,"zone":zone})).into_response()
            }
        },
    )?;

    let s = Arc::clone(&state);
    let router = router.post("/api/admin/domains/:id/providers/confirm-mx", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: MxConflictCheckInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            if !matches!(
                input.receiving_provider.as_str(),
                "none" | "cloudflare" | "resend" | "ses" | "smtp"
            ) {
                return ForgeError::BadRequest("unsupported receiving provider".to_owned())
                    .into_response();
            }
            if input.receiving_provider == "none" {
                match s
                    .db
                    .query_one(
                        "SELECT id FROM domains WHERE id = ?",
                        &[wasi_forge::db::SqlValue::from(id.as_str())],
                    )
                    .await
                {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        return ForgeError::NotFound("domain not found".to_owned()).into_response();
                    }
                    Err(error) => return error.into_response(),
                }
                return Json(serde_json::json!({"confirmed":input.confirmed,"mx_owner":"none"}))
                    .into_response();
            }
            let dns = match domain_dns_status(&s, &id).await {
                Ok(dns) => dns,
                Err(error) => return error.into_response(),
            };
            let owner = dns["mx_owner"].as_str().unwrap_or("unknown");
            if input.receiving_provider != "none"
                && owner != input.receiving_provider
                && owner != "none"
                && !input.confirmed
            {
                return ForgeError::Conflict(format!("MX_CONFLICT: current MX owner is {owner}"))
                    .into_response();
            }
            Json(serde_json::json!({"confirmed":input.confirmed,"mx_owner":owner})).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/admin/domains/:id/test-email", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: DomainTestEmailInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let to = input.to.trim().to_ascii_lowercase();
            if !wasi_forge::validation::is_valid_email(&to) {
                return ForgeError::BadRequest("invalid test recipient email".to_owned()).into_response();
            }
            let domain = match s.db.query_one("SELECT name FROM domains WHERE id = ?", &[wasi_forge::db::SqlValue::from(id.as_str())]).await {
                Ok(Some(row)) => row.text("name").unwrap_or_default(),
                Ok(None) => return ForgeError::NotFound("domain not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            let from = format!("wasi-mailer-test@{domain}");
            let message_id = match password::generate_opaque_token("testmail") {
                Ok(value) => format!("<{value}@{domain}>"),
                Err(error) => return error.into_response(),
            };
            let raw_mime = Bytes::from(format!("From: {from}\r\nTo: {to}\r\nSubject: WASI Mailer delivery test\r\nMessage-ID: {message_id}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nThis is a test message from WASI Mailer."));
            let receipt = match s.transport_resolver.send_for_domain(&domain, wasi_forge::mail::OutboundEmail {
                envelope_from:from, envelope_to:vec![to.clone()], message_id, raw_mime,
            }).await {
                Ok(receipt) => receipt,
                Err(error) => return error.into_response(),
            };
            audit_request(&s, &req, Some(&actor.id), "admin.domain.test_email", Some(("domain", &id)), serde_json::json!({"recipient":to})).await;
            Json(serde_json::json!({"sent":true,"provider_message_id":receipt.provider_message_id})).into_response()
        }
    })?;

    // GET /api/admin/domains/:id/providers
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/domains/:id/providers", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            if actor.role != UserRole::Admin {
                return ForgeError::Forbidden("administrator access required".to_owned())
                    .into_response();
            }
            let domain_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match domain_provider_settings(&s, &domain_id).await {
                Ok(settings) => Json(settings).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    // PUT /api/admin/domains/:id/providers
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/domains/:id/providers", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            if actor.role != UserRole::Admin {
                return ForgeError::Forbidden("administrator access required".to_owned())
                    .into_response();
            }
            let domain_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: DomainProvidersInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match update_domain_provider_settings(&s, &domain_id, &input).await {
                Ok(settings) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "admin.domain.providers.update",
                        Some(("domain", &domain_id)),
                        serde_json::json!({
                            "sending_provider": settings["sending_provider"],
                            "receiving_provider": settings["receiving_provider"],
                        }),
                    )
                    .await;
                    Json(settings).into_response()
                }
                Err(error) => error.into_response(),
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
                    ForgeError::NotFound("forwarding rule not found".to_owned()).into_response()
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

    let s = Arc::clone(&state);
    let router = router.get("/api/contacts/:id/recent-emails", move |req| {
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
            let contact = match s
                .db
                .query_one(
                    "SELECT email FROM contacts WHERE id = ? AND user_id = ?",
                    &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(Some(contact)) => contact,
                Ok(None) => {
                    return ForgeError::NotFound("contact not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            let email = match contact.opt_text("email") {
                Ok(Some(email)) => email,
                Ok(None) => return Json(serde_json::json!({ "emails": [] })).into_response(),
                Err(error) => return error.into_response(),
            };
            match list_contact_recent_emails(s.db.as_ref(), &user.id, &email).await {
                Ok(emails) => Json(serde_json::json!({ "emails": emails })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/contacts/:id/avatar", move |req| {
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
            let content_type = req
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("")
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            let extension = match content_type.as_str() {
                "image/png" => "png",
                "image/jpeg" => "jpg",
                "image/webp" => "webp",
                "image/gif" => "gif",
                _ => return ForgeError::BadRequest("avatar must be PNG, JPEG, WebP, or GIF".to_owned()).into_response(),
            };
            let bytes = req.body().clone();
            if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
                return ForgeError::BadRequest("avatar must be between 1 B and 2 MB".to_owned()).into_response();
            }
            let previous_key = match s
                .db
                .query_one(
                    "SELECT avatar_key FROM contacts WHERE id = ? AND user_id = ?",
                    &[SqlValue::from(id.as_str()), SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(Some(contact)) => match contact.opt_text("avatar_key") {
                    Ok(key) => key,
                    Err(error) => return error.into_response(),
                },
                Ok(None) => return ForgeError::NotFound("contact not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            let key = format!("contacts/{}/{id}.{extension}", user.id);
            if let Err(error) = s.store.put(&key, bytes, Some(&content_type)).await {
                return error.into_response();
            }
            if let Err(error) = s
                .db
                .execute(
                    "UPDATE contacts SET avatar_key = ?, updated_at = ? WHERE id = ? AND user_id = ?",
                    &[
                        SqlValue::from(key.as_str()),
                        SqlValue::from(s.clock.now_unix()),
                        SqlValue::from(id.as_str()),
                        SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            if let Some(previous_key) = previous_key.filter(|previous| previous != &key)
                && let Err(error) = s.store.delete(&previous_key).await
            {
                return error.into_response();
            }
            Json(serde_json::json!({ "avatar_url": format!("/api/contacts/{id}/avatar") })).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/contacts/:id/avatar", move |req| {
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
            let contact = match s
                .db
                .query_one(
                    "SELECT avatar_key FROM contacts WHERE id = ? AND user_id = ?",
                    &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(Some(contact)) => contact,
                Ok(None) => {
                    return ForgeError::NotFound("contact not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            let key = match contact.opt_text("avatar_key") {
                Ok(Some(key)) => key,
                Ok(None) => return StatusCode::NO_CONTENT.into_response(),
                Err(error) => return error.into_response(),
            };
            match s.store.get(&key).await {
                Ok(Some(object)) => Binary {
                    content_type: match key.rsplit_once('.').map(|(_, ext)| ext) {
                        Some("png") => "image/png",
                        Some("jpg") => "image/jpeg",
                        Some("webp") => "image/webp",
                        Some("gif") => "image/gif",
                        _ => "application/octet-stream",
                    }
                    .to_owned(),
                    body: object.bytes,
                    content_disposition: None,
                }
                .into_response(),
                Ok(None) => StatusCode::NO_CONTENT.into_response(),
                Err(error) => error.into_response(),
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
                Ok(None) => ForgeError::NotFound("contact not found".to_owned()).into_response(),
                Err(e) => e.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/contacts/:id/block", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct BlockInput {
                blocked: bool,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: BlockInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match set_contact_blocked(
                s.db.as_ref(),
                &user.id,
                &id,
                input.blocked,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(true) => Json(serde_json::json!({ "blocked": input.blocked })).into_response(),
                Ok(false) => ForgeError::NotFound("contact not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/messages/:id/block-sender", move |req| {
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
            let detail = match get_message_detail_with_options(s.db.as_ref(), &scope, &id, false)
                .await
            {
                Ok(Some(detail)) => detail,
                Ok(None) => {
                    return ForgeError::NotFound("message not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            match block_sender_for_user(
                s.db.as_ref(),
                &user.id,
                &detail.summary.sender_name,
                &detail.summary.sender_address,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(()) => Json(serde_json::json!({ "blocked": true })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/agent", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let stored = match load_stored_agent_config(s.db.as_ref()).await {
                Ok(config) => config,
                Err(error) => return error.into_response(),
            };
            Json(serde_json::json!({
                "provider": stored.provider,
                "model": stored.model,
                "key_configured": !stored.api_key_encrypted.is_empty(),
                "masked_key": if stored.api_key_encrypted.is_empty() { "" } else { "••••••••" },
                "base_url": stored.base_url,
                "account_id": stored.account_id,
                "temperature": stored.temperature,
                "max_tokens": stored.max_tokens,
                "monthly_token_budget": stored.monthly_token_budget,
            }))
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/admin/agent", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let input: AgentConfigInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            if !input.temperature.is_finite()
                || !(0.0..=2.0).contains(&input.temperature)
                || !(1..=65_536).contains(&input.max_tokens)
                || input.monthly_token_budget > 10_000_000_000
                || input.model.len() > 255
                || input.api_key.len() > 16_384
                || input.account_id.len() > 100
                || input.base_url.len() > 500
            {
                return ForgeError::BadRequest("invalid AI agent configuration".to_owned())
                    .into_response();
            }
            if let Err(error) =
                crate::agent::validate_base_url(&input.provider, &input.base_url)
            {
                return error.into_response();
            }
            let mut stored = match load_stored_agent_config(s.db.as_ref()).await {
                Ok(config) => config,
                Err(error) => return error.into_response(),
            };
            if !input.api_key.trim().is_empty() {
                stored.api_key_encrypted =
                    match crate::secret_box::encrypt(&s.secret_key, input.api_key.trim()) {
                        Ok(value) => value,
                        Err(error) => return error.into_response(),
                    };
            }
            stored.provider = input.provider;
            stored.model = input.model.trim().to_owned();
            stored.base_url = input.base_url.trim().trim_end_matches('/').to_owned();
            stored.account_id = input.account_id.trim().to_owned();
            stored.temperature = input.temperature;
            stored.max_tokens = input.max_tokens;
            stored.monthly_token_budget = input.monthly_token_budget;
            let value = match serde_json::to_string(&stored) {
                Ok(value) => value,
                Err(error) => return ForgeError::Internal(error.to_string()).into_response(),
            };
            let sql = match s.db.dialect() {
                SqlDialect::Mysql => "INSERT INTO app_settings (`key`, `value`, updated_at) VALUES ('ai_agent', ?, ?) ON DUPLICATE KEY UPDATE `value` = VALUES(`value`), updated_at = VALUES(updated_at)",
                SqlDialect::Sqlite | SqlDialect::Postgres => "INSERT INTO app_settings (key, value, updated_at) VALUES ('ai_agent', ?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            };
            match s.db.execute(sql, &[
                SqlValue::from(value.as_str()),
                SqlValue::from(s.clock.now_unix()),
            ]).await {
                Ok(_) => Json(serde_json::json!({
                    "saved": true,
                    "key_configured": !stored.api_key_encrypted.is_empty(),
                    "masked_key": if stored.api_key_encrypted.is_empty() { "" } else { "••••••••" }
                })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/admin/ai/test", move |req| {
        let s = Arc::clone(&s);
        async move { run_agent_connection_test(&s, req).await }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/admin/agent/test", move |req| {
        let s = Arc::clone(&s);
        async move { run_agent_connection_test(&s, req).await }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/agent/settings", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct AgentSettingsQuery {
                mailbox_id: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let query: AgentSettingsQuery = req.query().unwrap_or_default();
            let mailbox_id = query.mailbox_id;
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::ReadOnly,
            )
            .await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&mailbox_id) {
                return ForgeError::Forbidden("mailbox access denied".to_owned()).into_response();
            }
            match s.db.query_one(
                "SELECT enabled, instructions, allowed_tools_json, require_approval_send FROM mailbox_agent_settings WHERE mailbox_id = ?",
                &[SqlValue::from(mailbox_id.as_str())],
            ).await {
                Ok(Some(row)) => {
                    let tools: Vec<String> = serde_json::from_str(&row.text("allowed_tools_json").unwrap_or_default()).unwrap_or_default();
                    Json(serde_json::json!({
                        "mailbox_id": mailbox_id,
                        "enabled": row.bool("enabled").unwrap_or(true),
                        "instructions": row.text("instructions").unwrap_or_default(),
                        "allowed_tools": tools,
                        "require_approval_before_send": row.bool("require_approval_send").unwrap_or(true),
                    })).into_response()
                }
                Ok(None) => Json(serde_json::json!({
                    "mailbox_id": mailbox_id,
                    "enabled": true,
                    "instructions": "",
                    "allowed_tools": ["search_messages","read_message","list_threads","list_messages","draft_reply","send_message","list_events","create_event","search_contacts"],
                    "require_approval_before_send": true,
                })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/agent/settings", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: MailboxAgentSettingsInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let valid_tools = [
                "search_messages", "read_message", "list_threads", "list_messages", "draft_reply",
                "send_message", "list_events", "create_event", "search_contacts",
            ];
            if input.instructions.len() > 8_000
                || input.allowed_tools.len() > valid_tools.len()
                || input.allowed_tools.iter().any(|tool| !valid_tools.contains(&tool.as_str()))
            {
                return ForgeError::BadRequest("invalid mailbox agent settings".to_owned())
                    .into_response();
            }
            let scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::FullAccess,
            )
            .await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) {
                return ForgeError::Forbidden("full mailbox access required".to_owned())
                    .into_response();
            }
            let tools = match serde_json::to_string(&input.allowed_tools) {
                Ok(value) => value,
                Err(error) => return ForgeError::Internal(error.to_string()).into_response(),
            };
            let sql = match s.db.dialect() {
                SqlDialect::Mysql => "INSERT INTO mailbox_agent_settings (mailbox_id, enabled, instructions, allowed_tools_json, require_approval_send, updated_at) VALUES (?, ?, ?, ?, ?, ?) ON DUPLICATE KEY UPDATE enabled = VALUES(enabled), instructions = VALUES(instructions), allowed_tools_json = VALUES(allowed_tools_json), require_approval_send = VALUES(require_approval_send), updated_at = VALUES(updated_at)",
                SqlDialect::Sqlite | SqlDialect::Postgres => "INSERT INTO mailbox_agent_settings (mailbox_id, enabled, instructions, allowed_tools_json, require_approval_send, updated_at) VALUES (?, ?, ?, ?, ?, ?) ON CONFLICT(mailbox_id) DO UPDATE SET enabled = excluded.enabled, instructions = excluded.instructions, allowed_tools_json = excluded.allowed_tools_json, require_approval_send = excluded.require_approval_send, updated_at = excluded.updated_at",
            };
            match s.db.execute(sql, &[
                SqlValue::from(input.mailbox_id.as_str()),
                SqlValue::from(input.enabled),
                SqlValue::from(input.instructions.as_str()),
                SqlValue::from(tools.as_str()),
                SqlValue::from(input.require_approval_before_send),
                SqlValue::from(s.clock.now_unix()),
            ]).await {
                Ok(_) => Json(serde_json::json!({"saved":true})).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    // Agent conversations, history, approvals and long-running jobs.
    let s = Arc::clone(&state);
    let router = router.get("/api/agent/conversations", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly).await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if scope.mailbox_ids().is_empty() {
                return Json(serde_json::json!({"conversations":[]})).into_response();
            }
            let placeholders = std::iter::repeat_n("?", scope.mailbox_ids().len()).collect::<Vec<_>>().join(",");
            let sql = format!(
                "SELECT id, mailbox_id, title, created_at, updated_at FROM agent_conversations
                 WHERE user_id = ? AND mailbox_id IN ({placeholders}) ORDER BY updated_at DESC LIMIT 50"
            );
            let mut params = vec![SqlValue::from(user.id.as_str())];
            params.extend(scope.mailbox_ids().iter().map(|id| SqlValue::from(id.as_str())));
            match s.db.query(&sql, &params).await {
                Ok(rows) => Json(serde_json::json!({
                    "conversations":rows.iter().map(|row| serde_json::json!({
                        "id":row.text("id").unwrap_or_default(),
                        "mailbox_id":row.text("mailbox_id").unwrap_or_default(),
                        "title":row.text("title").unwrap_or_default(),
                        "created_at":row.i64("created_at").unwrap_or_default(),
                        "updated_at":row.i64("updated_at").unwrap_or_default(),
                    })).collect::<Vec<_>>()
                })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/agent/conversations", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct NewConversation {
                mailbox_id: String,
                #[serde(default)]
                title: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: NewConversation = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly).await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) {
                return ForgeError::Forbidden("mailbox access denied".to_owned()).into_response();
            }
            let id = match password::generate_opaque_token("agc") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let now = s.clock.now_unix();
            let title = if input.title.trim().is_empty() { "New chat" } else { input.title.trim() };
            match s.db.execute(
                "INSERT INTO agent_conversations (id, user_id, mailbox_id, title, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
                &[
                    SqlValue::from(id.as_str()), SqlValue::from(user.id.as_str()),
                    SqlValue::from(input.mailbox_id.as_str()), SqlValue::from(title),
                    SqlValue::from(now), SqlValue::from(now),
                ],
            ).await {
                Ok(_) => Json(serde_json::json!({"id":id,"mailbox_id":input.mailbox_id,"title":title})).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/agent/conversations/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly).await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            let conversation = match s.db.query_one(
                "SELECT id, mailbox_id, title FROM agent_conversations WHERE id = ? AND user_id = ?",
                &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
            ).await {
                Ok(Some(row)) if scope.contains(&row.text("mailbox_id").unwrap_or_default()) => row,
                Ok(_) => return ForgeError::NotFound("conversation not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            let rows = match s.db.query(
                "SELECT id, role, content, tool_trace_json, created_at FROM agent_chat_messages WHERE conversation_id = ? ORDER BY created_at ASC, CASE WHEN role = 'user' THEN 0 ELSE 1 END ASC, id ASC",
                &[SqlValue::from(id)],
            ).await {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let attachment_rows = match s.db.query(
                "SELECT id, message_id, kind, filename, content_type, size_bytes, text_content FROM agent_chat_attachments WHERE conversation_id = ? ORDER BY created_at, id",
                &[SqlValue::from(id)],
            ).await {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let mut attachments_by_message = HashMap::<String, Vec<serde_json::Value>>::new();
            for attachment in &attachment_rows {
                if let Some(message_id) = attachment.opt_text("message_id").ok().flatten() {
                    attachments_by_message
                        .entry(message_id)
                        .or_default()
                        .push(ai_chat_attachment_json(attachment));
                }
            }
            let approvals = match s.db.query(
                "SELECT id, request_json, status, created_at FROM agent_send_approvals WHERE conversation_id = ? AND user_id = ? ORDER BY created_at",
                &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
            ).await {
                Ok(rows) => rows.iter().map(|row| {
                    let request = row.text("request_json").ok().and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok()).unwrap_or_default();
                    serde_json::json!({
                        "id":row.text("id").unwrap_or_default(),
                        "status":row.text("status").unwrap_or_default(),
                        "to":request["to"],
                        "subject":request["subject"],
                        "body_text":request["body_text"],
                    })
                }).collect::<Vec<_>>(),
                Err(error) => return error.into_response(),
            };
            Json(serde_json::json!({
                "id":conversation.text("id").unwrap_or_default(),
                "mailbox_id":conversation.text("mailbox_id").unwrap_or_default(),
                "title":conversation.text("title").unwrap_or_default(),
                "messages":rows.iter().map(|row| {
                    let message_id = row.text("id").unwrap_or_default();
                    serde_json::json!({
                    "id":message_id,
                    "role":row.text("role").unwrap_or_default(),
                    "content":row.text("content").unwrap_or_default(),
                    "tool_trace":row.text("tool_trace_json").ok().and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok()).unwrap_or_else(|| serde_json::json!([])),
                    "created_at":row.i64("created_at").unwrap_or_default(),
                    "attachments":attachments_by_message.get(&message_id).cloned().unwrap_or_default(),
                })}).collect::<Vec<_>>(),
                "approvals":approvals,
            })).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/agent/approvals/:id/decision", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct ApprovalDecision {
                approve: bool,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let decision: ApprovalDecision = match req.json() {
                Ok(decision) => decision,
                Err(error) => return error.into_response(),
            };
            let approval = match s.db.query_one(
                "SELECT a.conversation_id, a.request_json, a.status, c.mailbox_id
                 FROM agent_send_approvals a JOIN agent_conversations c ON c.id = a.conversation_id
                 WHERE a.id = ? AND a.user_id = ?",
                &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
            ).await {
                Ok(Some(row)) => row,
                Ok(None) => return ForgeError::NotFound("approval not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            if approval.text("status").unwrap_or_default() != "pending" {
                return ForgeError::Conflict("approval is no longer pending".to_owned()).into_response();
            }
            let send_scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::SendOnBehalf).await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            let mailbox_id = approval.text("mailbox_id").unwrap_or_default();
            if !send_scope.contains(&mailbox_id) {
                return ForgeError::Forbidden("send permission denied".to_owned()).into_response();
            }
            let now = s.clock.now_unix();
            if decision.approve {
                let mut input: SendInput = match serde_json::from_str(&approval.text("request_json").unwrap_or_default()) {
                    Ok(input) => input,
                    Err(_) => return ForgeError::BadRequest("stored send request is invalid".to_owned()).into_response(),
                };
                if input.mailbox_id.is_empty() {
                    input.mailbox_id = mailbox_id;
                }
                if !send_scope.contains(&input.mailbox_id) {
                    return ForgeError::Forbidden("send permission denied".to_owned()).into_response();
                }
                match s.db.execute(
                    "UPDATE agent_send_approvals SET status = 'approving' WHERE id = ? AND user_id = ? AND status = 'pending'",
                    &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
                ).await {
                    Ok(1) => {}
                    Ok(_) => return ForgeError::Conflict("approval is no longer pending".to_owned()).into_response(),
                    Err(error) => return error.into_response(),
                }
                if let Err(error) = send_message(
                    s.db.as_ref(), s.store.as_ref(), s.transport_resolver.as_ref(), &send_scope, &input, now,
                ).await {
                    let _ = s.db.execute(
                        "UPDATE agent_send_approvals SET status = 'pending' WHERE id = ? AND user_id = ? AND status = 'approving'",
                        &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
                    ).await;
                    return error.into_response();
                }
                match s.db.execute(
                    "UPDATE agent_send_approvals SET status = 'approved', decided_at = ? WHERE id = ? AND user_id = ? AND status = 'approving'",
                    &[SqlValue::from(now), SqlValue::from(id), SqlValue::from(user.id.as_str())],
                ).await {
                    Ok(1) => Json(serde_json::json!({"id":id,"status":"approved"})).into_response(),
                    Ok(_) => ForgeError::Conflict("approval state changed during send".to_owned()).into_response(),
                    Err(error) => error.into_response(),
                }
            } else {
                match s.db.execute(
                    "UPDATE agent_send_approvals SET status = 'rejected', decided_at = ? WHERE id = ? AND user_id = ? AND status = 'pending'",
                    &[SqlValue::from(now), SqlValue::from(id), SqlValue::from(user.id.as_str())],
                ).await {
                    Ok(1) => Json(serde_json::json!({"id":id,"status":"rejected"})).into_response(),
                    Ok(_) => ForgeError::Conflict("approval is no longer pending".to_owned()).into_response(),
                    Err(error) => error.into_response(),
                }
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/agent/jobs/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .query_one(
                    "SELECT j.status, j.progress, j.result, c.mailbox_id FROM agent_jobs j
                 JOIN agent_conversations c ON c.id = j.conversation_id
                 WHERE j.id = ? AND j.user_id = ?",
                    &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => {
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
                    if !scope.contains(&row.text("mailbox_id").unwrap_or_default()) {
                        return ForgeError::NotFound("agent job not found".to_owned())
                            .into_response();
                    }
                    let status = row.text("status").unwrap_or_default();
                    let result = row.opt_text("result").ok().flatten();
                    let error = if status == "failed" {
                        result.clone()
                    } else {
                        None
                    };
                    Json(serde_json::json!({
                        "status":status,
                        "progress":row.text("progress").unwrap_or_default(),
                        "result":result,
                        "error":error,
                    }))
                    .into_response()
                }
                Ok(None) => ForgeError::NotFound("agent job not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/ai/uploads", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct UploadQuery {
                filename: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let query: UploadQuery = match req.query() {
                Ok(query) => query,
                Err(error) => return error.into_response(),
            };
            let filename = query.filename.trim().to_owned();
            if filename.is_empty() || filename.chars().count() > 255 {
                return ForgeError::BadRequest("filename must be between 1 and 255 characters".to_owned())
                    .into_response();
            }
            let data = req.body().clone();
            if data.is_empty() {
                return ForgeError::BadRequest("file must not be empty".to_owned()).into_response();
            }
            let extension = filename
                .rsplit_once('.')
                .map(|(_, extension)| extension.to_ascii_lowercase())
                .unwrap_or_default();
            let general = match load_general(s.db.as_ref()).await {
                Ok(settings) => settings,
                Err(error) => return error.into_response(),
            };
            if general
                .blocked_attachment_extensions
                .iter()
                .any(|blocked| blocked.eq_ignore_ascii_case(&extension))
            {
                return ForgeError::Forbidden("file extension is blocked by workspace policy".to_owned())
                    .into_response();
            }
            let (content_type, text_content) = if data.starts_with(b"\x89PNG") {
                ("image/png".to_owned(), None)
            } else if data.starts_with(b"\xff\xd8\xff") {
                ("image/jpeg".to_owned(), None)
            } else if data.starts_with(b"GIF8") {
                ("image/gif".to_owned(), None)
            } else if data.len() >= 12
                && data.starts_with(b"RIFF")
                && &data[8..12] == b"WEBP"
            {
                ("image/webp".to_owned(), None)
            } else if data.starts_with(b"%PDF-") {
                ("application/pdf".to_owned(), None)
            } else {
                let text_type = match extension.as_str() {
                    "txt" => Some("text/plain"),
                    "csv" => Some("text/csv"),
                    "md" => Some("text/markdown"),
                    "json" => Some("application/json"),
                    _ => None,
                };
                let Some(text_type) = text_type else {
                    return ForgeError::BadRequest(
                        "This file type can't be sent to the assistant".to_owned(),
                    )
                    .into_response();
                };
                let text = match std::str::from_utf8(&data) {
                    Ok(text) => text.to_owned(),
                    Err(_) => {
                        return ForgeError::BadRequest(
                            "text files must contain valid UTF-8".to_owned(),
                        )
                        .into_response();
                    }
                };
                (text_type.to_owned(), Some(text))
            };
            let size_bytes = data.len();
            let max_bytes = ai_attachment_unreadable_reason(&content_type, size_bytes as i64)
                .map(|_| match content_type.as_str() {
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp" => 5 * 1024 * 1024,
                    "application/pdf" => 10 * 1024 * 1024,
                    _ => 1024 * 1024,
                });
            if let Some(max_bytes) = max_bytes
                && size_bytes > max_bytes
            {
                return ForgeError::PayloadTooLarge { max_bytes }.into_response();
            }
            let id = match password::generate_opaque_token("aga") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let storage_key = format!("ai-chat/{}/{}", user.id, id);
            if let Err(error) = s
                .store
                .put(&storage_key, data, Some(&content_type))
                .await
            {
                return error.into_response();
            }
            let text_value = text_content
                .as_deref()
                .map(SqlValue::from)
                .unwrap_or(SqlValue::Null);
            let result = s.db.execute(
                "INSERT INTO agent_chat_attachments (id, user_id, kind, filename, content_type, size_bytes, storage_key, text_content, created_at) VALUES (?, ?, 'upload', ?, ?, ?, ?, ?, ?)",
                &[
                    SqlValue::from(id.as_str()),
                    SqlValue::from(user.id.as_str()),
                    SqlValue::from(filename.as_str()),
                    SqlValue::from(content_type.as_str()),
                    SqlValue::from(i64::try_from(size_bytes).unwrap_or(i64::MAX)),
                    SqlValue::from(storage_key.as_str()),
                    text_value,
                    SqlValue::from(s.clock.now_unix()),
                ],
            ).await;
            if let Err(error) = result {
                let _ = s.store.delete(&storage_key).await;
                return error.into_response();
            }
            Json(serde_json::json!({
                "id":id,
                "kind":"upload",
                "filename":filename,
                "content_type":content_type,
                "size_bytes":size_bytes,
                "url":format!("/api/ai/attachments/{id}")
            })).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/ai/uploads/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let row = match s.db.query_one(
                "SELECT storage_key FROM agent_chat_attachments WHERE id = ? AND user_id = ? AND kind = 'upload' AND message_id IS NULL",
                &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
            ).await {
                Ok(Some(row)) => row,
                Ok(None) => return ForgeError::NotFound("upload not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            let storage_key = row.text("storage_key").unwrap_or_default();
            if let Err(error) = s.store.delete(&storage_key).await {
                return error.into_response();
            }
            match s.db.execute(
                "DELETE FROM agent_chat_attachments WHERE id = ? AND user_id = ? AND kind = 'upload' AND message_id IS NULL",
                &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
            ).await {
                Ok(1..) => Json(serde_json::json!({"deleted":true})).into_response(),
                Ok(_) => ForgeError::NotFound("upload not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/ai/attachments/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct DispositionQuery {
                disposition: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let row = match s.db.query_one(
                "SELECT kind, filename, content_type, storage_key, source_attachment_id FROM agent_chat_attachments WHERE id = ? AND user_id = ?",
                &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
            ).await {
                Ok(Some(row)) => row,
                Ok(None) => return ForgeError::NotFound("attachment not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            let kind = row.text("kind").unwrap_or_default();
            let filename = row.text("filename").unwrap_or_default();
            let (content_type, data) = match kind.as_str() {
                "upload" => {
                    let content_type = row.text("content_type").unwrap_or_default();
                    let storage_key = row.text("storage_key").unwrap_or_default();
                    match s.store.get(&storage_key).await {
                        Ok(Some(data)) => (content_type, data.bytes),
                        Ok(None) => return ForgeError::NotFound("attachment object missing".to_owned()).into_response(),
                        Err(error) => return error.into_response(),
                    }
                }
                "mail_attachment" => {
                    let scope = match resolve_mailbox_scope(
                        s.db.as_ref(),
                        &user.id,
                        MailboxPermission::ReadOnly,
                    ).await {
                        Ok(scope) => scope,
                        Err(error) => return error.into_response(),
                    };
                    let source_id = row.text("source_attachment_id").unwrap_or_default();
                    let record = match get_attachment(s.db.as_ref(), &scope, &source_id).await {
                        Ok(Some(record)) => record,
                        Ok(None) => return ForgeError::NotFound("attachment not found".to_owned()).into_response(),
                        Err(error) => return error.into_response(),
                    };
                    match s.store.get(&record.storage_key).await {
                        Ok(Some(data)) => (record.meta.content_type, data.bytes),
                        Ok(None) => return ForgeError::NotFound("attachment object missing".to_owned()).into_response(),
                        Err(error) => return error.into_response(),
                    }
                }
                _ => return ForgeError::NotFound("attachment not found".to_owned()).into_response(),
            };
            if content_type == "application/x-mailer-blocked" {
                return ForgeError::Forbidden("attachment blocked by workspace policy".to_owned())
                    .into_response();
            }
            let want_inline = req
                .query::<DispositionQuery>()
                .unwrap_or_default()
                .disposition
                .as_deref()
                == Some("inline");
            let disposition = if want_inline && is_safe_inline_mime(&content_type) {
                "inline"
            } else {
                "attachment"
            };
            let safe_name = filename.replace(['"', '\r', '\n', '\\'], "_");
            Binary {
                content_type,
                body: data,
                content_disposition: Some(format!("{disposition}; filename=\"{safe_name}\"")),
            }
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/ai/attachment-search", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct SearchQuery {
                q: String,
                message_id: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let query: SearchQuery = match req.query() {
                Ok(query) => query,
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
            if scope.mailbox_ids().is_empty() {
                return Json(serde_json::json!({"attachments":[]})).into_response();
            }
            let placeholders = std::iter::repeat_n("?", scope.mailbox_ids().len())
                .collect::<Vec<_>>()
                .join(",");
            let mut results = Vec::new();
            let mut seen = BTreeSet::new();
            if let Some(message_id) = query.message_id.as_deref() {
                let mailbox = match s.db.query_one(
                    "SELECT mailbox_id FROM messages WHERE id = ?",
                    &[SqlValue::from(message_id)],
                ).await {
                    Ok(row) => row,
                    Err(error) => return error.into_response(),
                };
                if mailbox
                    .as_ref()
                    .and_then(|row| row.text("mailbox_id").ok())
                    .is_some_and(|mailbox_id| scope.contains(&mailbox_id))
                {
                    let sql = format!(
                        "SELECT a.id, a.filename, a.content_type, a.size_bytes, a.message_id, m.subject, m.sender_address
                         FROM attachments a JOIN messages m ON m.id = a.message_id
                         WHERE a.message_id = ? AND m.mailbox_id IN ({placeholders})
                         ORDER BY a.id"
                    );
                    let mut params = vec![SqlValue::from(message_id)];
                    params.extend(
                        scope
                            .mailbox_ids()
                            .iter()
                            .map(|mailbox| SqlValue::from(mailbox.as_str())),
                    );
                    let rows = match s.db.query(&sql, &params).await {
                        Ok(rows) => rows,
                        Err(error) => return error.into_response(),
                    };
                    for row in &rows {
                        let id = row.text("id").unwrap_or_default();
                        if seen.insert(id) {
                            results.push(ai_mail_attachment_search_json(row));
                        }
                    }
                }
            }
            let escaped_query = query
                .q
                .to_lowercase()
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            let pattern = format!("%{escaped_query}%");
            let escape_clause = match s.db.dialect() {
                SqlDialect::Sqlite => r"ESCAPE '\'",
                SqlDialect::Postgres => r"ESCAPE E'\\'",
                SqlDialect::Mysql => r"ESCAPE '\\'",
            };
            let sql = format!(
                "SELECT a.id, a.filename, a.content_type, a.size_bytes, a.message_id, m.subject, m.sender_address
                 FROM attachments a JOIN messages m ON m.id = a.message_id
                 WHERE m.mailbox_id IN ({placeholders}) AND LOWER(a.filename) LIKE ? {escape_clause}
                 ORDER BY m.received_at DESC LIMIT 20"
            );
            let mut params = scope
                .mailbox_ids()
                .iter()
                .map(|mailbox| SqlValue::from(mailbox.as_str()))
                .collect::<Vec<_>>();
            params.push(SqlValue::from(pattern.as_str()));
            let rows = match s.db.query(&sql, &params).await {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            for row in &rows {
                let id = row.text("id").unwrap_or_default();
                if seen.insert(id) {
                    results.push(ai_mail_attachment_search_json(row));
                }
            }
            Json(serde_json::json!({"attachments":results})).into_response()
        }
    })?;

    // POST /api/ai/chat (provider-backed, mailbox-scoped assistant)
    let s = Arc::clone(&state);
    let router = router.post("/api/ai/chat", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct AiChatReq {
                prompt: String,
                #[serde(default)]
                message_id: Option<String>,
                #[serde(default)]
                mailbox_id: Option<String>,
                #[serde(default)]
                conversation_id: Option<String>,
                #[serde(default)]
                attachments: Vec<AiChatAttachmentRef>,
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
            if (prompt.is_empty() && payload.attachments.is_empty()) || prompt.len() > 20_000 {
                return ForgeError::BadRequest("prompt is required".to_owned()).into_response();
            }
            let prompt = if prompt.is_empty() {
                "Please review the attached."
            } else {
                prompt
            };
            if payload.attachments.len() > 5 {
                return ForgeError::BadRequest("a chat message can include at most five attachments".to_owned())
                    .into_response();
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
            let mailbox_id = if let Some(conversation_id) = payload.conversation_id.as_deref() {
                match s.db.query_one(
                    "SELECT mailbox_id FROM agent_conversations WHERE id = ? AND user_id = ?",
                    &[SqlValue::from(conversation_id), SqlValue::from(user.id.as_str())],
                ).await {
                    Ok(Some(row)) => {
                        let id = row.text("mailbox_id").unwrap_or_default();
                        if !scope.contains(&id) {
                            return ForgeError::NotFound("conversation not found".to_owned()).into_response();
                        }
                        id
                    }
                    Ok(None) => return ForgeError::NotFound("conversation not found".to_owned()).into_response(),
                    Err(error) => return error.into_response(),
                }
            } else {
                payload
                    .mailbox_id
                    .as_deref()
                    .filter(|mailbox_id| scope.contains(mailbox_id))
                    .or_else(|| scope.mailbox_ids().first().map(String::as_str))
                    .unwrap_or_default()
                    .to_owned()
            };
            if mailbox_id.is_empty() {
                return ForgeError::Forbidden("no accessible mailbox is available".to_owned())
                    .into_response();
            }
            let mut resolved_attachments =
                Vec::with_capacity(payload.attachments.len());
            for attachment in &payload.attachments {
                match attachment {
                    AiChatAttachmentRef::Upload { id } => {
                        let row = match s.db.query_one(
                            "SELECT filename, content_type, size_bytes, storage_key, text_content, message_id FROM agent_chat_attachments WHERE id = ? AND user_id = ? AND kind = 'upload'",
                            &[SqlValue::from(id.as_str()), SqlValue::from(user.id.as_str())],
                        ).await {
                            Ok(Some(row)) => row,
                            Ok(None) => return ForgeError::NotFound("upload not found".to_owned()).into_response(),
                            Err(error) => return error.into_response(),
                        };
                        if row.opt_text("message_id").ok().flatten().is_some() {
                            return ForgeError::BadRequest("upload has already been attached to a message".to_owned())
                                .into_response();
                        }
                        let content_type = row.text("content_type").unwrap_or_default();
                        let size_bytes = row.i64("size_bytes").unwrap_or_default();
                        if let Some(reason) =
                            ai_attachment_unreadable_reason(&content_type, size_bytes)
                        {
                            return ForgeError::BadRequest(reason.to_owned()).into_response();
                        }
                        resolved_attachments.push(ResolvedAiChatAttachment {
                            id: id.clone(),
                            kind: "upload",
                            filename: row.text("filename").unwrap_or_default(),
                            content_type,
                            size_bytes,
                            storage_key: Some(row.text("storage_key").unwrap_or_default()),
                            source_attachment_id: None,
                            source_message_id: None,
                            text_content: row.opt_text("text_content").ok().flatten(),
                        });
                    }
                    AiChatAttachmentRef::MailAttachment { id } => {
                        let record = match get_attachment(s.db.as_ref(), &scope, id).await {
                            Ok(Some(record)) => record,
                            Ok(None) => return ForgeError::NotFound("attachment not found".to_owned()).into_response(),
                            Err(error) => return error.into_response(),
                        };
                        if let Some(reason) = ai_attachment_unreadable_reason(
                            &record.meta.content_type,
                            record.meta.size_bytes,
                        ) {
                            return ForgeError::BadRequest(reason.to_owned()).into_response();
                        }
                        let source_message_id = match s.db.query_one(
                            "SELECT message_id FROM attachments WHERE id = ? AND mailbox_id = ?",
                            &[SqlValue::from(id.as_str()), SqlValue::from(record.mailbox_id.as_str())],
                        ).await {
                            Ok(Some(row)) => row.text("message_id").unwrap_or_default(),
                            Ok(None) => return ForgeError::NotFound("attachment not found".to_owned()).into_response(),
                            Err(error) => return error.into_response(),
                        };
                        let attachment_id = match password::generate_opaque_token("aga") {
                            Ok(id) => id,
                            Err(error) => return error.into_response(),
                        };
                        resolved_attachments.push(ResolvedAiChatAttachment {
                            id: attachment_id,
                            kind: "mail_attachment",
                            filename: record.meta.filename,
                            content_type: normalized_mime(&record.meta.content_type),
                            size_bytes: record.meta.size_bytes,
                            storage_key: Some(record.storage_key),
                            source_attachment_id: Some(id.clone()),
                            source_message_id: Some(source_message_id),
                            text_content: None,
                        });
                    }
                    AiChatAttachmentRef::Quote {
                        text,
                        source_message_id,
                        label,
                    } => {
                        let text = text.trim();
                        if text.is_empty() || text.chars().count() > 20_000 {
                            return ForgeError::BadRequest(
                                "quoted text must contain 1 to 20000 characters".to_owned(),
                            )
                            .into_response();
                        }
                        let label = label
                            .as_deref()
                            .map(str::trim)
                            .filter(|label| !label.is_empty())
                            .unwrap_or("Quoted text");
                        if label.chars().count() > 200 {
                            return ForgeError::BadRequest(
                                "quote labels must be at most 200 characters".to_owned(),
                            )
                            .into_response();
                        }
                        if let Some(source_id) = source_message_id.as_deref() {
                            let placeholders = std::iter::repeat_n("?", scope.mailbox_ids().len())
                                .collect::<Vec<_>>()
                                .join(",");
                            let sql = format!(
                                "SELECT id FROM messages WHERE id = ? AND mailbox_id IN ({placeholders})"
                            );
                            let mut params = vec![SqlValue::from(source_id)];
                            params.extend(
                                scope
                                    .mailbox_ids()
                                    .iter()
                                    .map(|mailbox| SqlValue::from(mailbox.as_str())),
                            );
                            match s.db.query_one(&sql, &params).await {
                                Ok(Some(_)) => {}
                                Ok(None) => return ForgeError::NotFound("source message not found".to_owned()).into_response(),
                                Err(error) => return error.into_response(),
                            }
                        }
                        let attachment_id = match password::generate_opaque_token("aga") {
                            Ok(id) => id,
                            Err(error) => return error.into_response(),
                        };
                        resolved_attachments.push(ResolvedAiChatAttachment {
                            id: attachment_id,
                            kind: "quote",
                            filename: label.to_owned(),
                            content_type: "text/plain".to_owned(),
                            size_bytes: i64::try_from(text.len()).unwrap_or(i64::MAX),
                            storage_key: None,
                            source_attachment_id: None,
                            source_message_id: source_message_id.clone(),
                            text_content: Some(text.to_owned()),
                        });
                    }
                }
            }
            let send_scope = match resolve_mailbox_scope(
                s.db.as_ref(),
                &user.id,
                MailboxPermission::SendOnBehalf,
            )
            .await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            let mailbox_settings = match s.db.query_one(
                "SELECT enabled, instructions, allowed_tools_json, require_approval_send FROM mailbox_agent_settings WHERE mailbox_id = ?",
                &[SqlValue::from(mailbox_id.as_str())],
            ).await {
                Ok(row) => row,
                Err(error) => return error.into_response(),
            };
            let enabled = mailbox_settings.as_ref().map(|row| row.bool("enabled").unwrap_or(true)).unwrap_or(true);
            if !enabled {
                return ForgeError::Forbidden("AI assistant is disabled for this mailbox".to_owned())
                    .into_response();
            }
            let instructions = mailbox_settings.as_ref()
                .and_then(|row| row.text("instructions").ok())
                .unwrap_or_default();
            let allowed_tools = mailbox_settings.as_ref()
                .and_then(|row| row.text("allowed_tools_json").ok())
                .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
                .unwrap_or_else(|| vec![
                    "search_messages".to_owned(), "read_message".to_owned(), "list_threads".to_owned(),
                    "list_messages".to_owned(),
                    "draft_reply".to_owned(), "send_message".to_owned(), "list_events".to_owned(),
                    "create_event".to_owned(), "search_contacts".to_owned(),
                ]);
            let require_approval = mailbox_settings.as_ref()
                .map(|row| row.bool("require_approval_send").unwrap_or(true))
                .unwrap_or(true);
            let now = s.clock.now_unix();
            let conversation_id = if let Some(id) = payload.conversation_id.as_deref() {
                match s.db.query_one(
                    "SELECT mailbox_id FROM agent_conversations WHERE id = ? AND user_id = ?",
                    &[SqlValue::from(id), SqlValue::from(user.id.as_str())],
                ).await {
                    Ok(Some(row)) if scope.contains(&row.text("mailbox_id").unwrap_or_default()) => id.to_owned(),
                    Ok(_) => return ForgeError::NotFound("conversation not found".to_owned()).into_response(),
                    Err(error) => return error.into_response(),
                }
            } else {
                let id = match password::generate_opaque_token("agc") {
                    Ok(id) => id,
                    Err(error) => return error.into_response(),
                };
                let title = prompt.chars().take(80).collect::<String>();
                if let Err(error) = s.db.execute(
                    "INSERT INTO agent_conversations (id, user_id, mailbox_id, title, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?)",
                    &[
                        SqlValue::from(id.as_str()), SqlValue::from(user.id.as_str()),
                        SqlValue::from(mailbox_id.as_str()), SqlValue::from(title.as_str()),
                        SqlValue::from(now), SqlValue::from(now),
                    ],
                ).await {
                    return error.into_response();
                }
                id
            };
            let user_message_id = match password::generate_opaque_token("agm") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let chat_response = async {
            if let Err(error) = s.db.execute(
                "INSERT INTO agent_chat_messages (id, conversation_id, role, content, tool_trace_json, created_at) VALUES (?, ?, 'user', ?, '[]', ?)",
                &[
                    SqlValue::from(user_message_id.as_str()),
                    SqlValue::from(conversation_id.as_str()),
                    SqlValue::from(prompt),
                    SqlValue::from(now),
                ],
            ).await {
                return error.into_response();
            }
            for attachment in &resolved_attachments {
                if attachment.kind == "upload" {
                    match s.db.execute(
                        "UPDATE agent_chat_attachments SET conversation_id = ?, message_id = ? WHERE id = ? AND user_id = ? AND kind = 'upload' AND message_id IS NULL",
                        &[
                            SqlValue::from(conversation_id.as_str()),
                            SqlValue::from(user_message_id.as_str()),
                            SqlValue::from(attachment.id.as_str()),
                            SqlValue::from(user.id.as_str()),
                        ],
                    ).await {
                        Ok(1..) => {}
                        Ok(_) => return ForgeError::BadRequest("upload has already been attached to a message".to_owned()).into_response(),
                        Err(error) => return error.into_response(),
                    }
                } else {
                    let source_attachment_id = attachment
                        .source_attachment_id
                        .as_deref()
                        .map(SqlValue::from)
                        .unwrap_or(SqlValue::Null);
                    let source_message_id = attachment
                        .source_message_id
                        .as_deref()
                        .map(SqlValue::from)
                        .unwrap_or(SqlValue::Null);
                    let text_content = attachment
                        .text_content
                        .as_deref()
                        .map(SqlValue::from)
                        .unwrap_or(SqlValue::Null);
                    if let Err(error) = s.db.execute(
                        "INSERT INTO agent_chat_attachments (id, user_id, conversation_id, message_id, kind, filename, content_type, size_bytes, source_attachment_id, source_message_id, text_content, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                        &[
                            SqlValue::from(attachment.id.as_str()),
                            SqlValue::from(user.id.as_str()),
                            SqlValue::from(conversation_id.as_str()),
                            SqlValue::from(user_message_id.as_str()),
                            SqlValue::from(attachment.kind),
                            SqlValue::from(attachment.filename.as_str()),
                            SqlValue::from(attachment.content_type.as_str()),
                            SqlValue::from(attachment.size_bytes),
                            source_attachment_id,
                            source_message_id,
                            text_content,
                            SqlValue::from(now),
                        ],
                    ).await {
                        return error.into_response();
                    }
                }
            }
            let mut provider_attachments =
                Vec::with_capacity(resolved_attachments.len());
            for attachment in &resolved_attachments {
                let is_text = matches!(
                    attachment.content_type.as_str(),
                    "text/plain" | "text/csv" | "text/markdown" | "text/x-markdown" | "application/json"
                );
                if attachment.kind == "quote" || is_text {
                    let text = if let Some(text) = attachment.text_content.as_ref() {
                        text.clone()
                    } else {
                        let storage_key = attachment.storage_key.as_deref().unwrap_or_default();
                        let data = match s.store.get(storage_key).await {
                            Ok(Some(data)) => data.bytes,
                            Ok(None) => return ForgeError::NotFound("attachment object missing".to_owned()).into_response(),
                            Err(error) => return error.into_response(),
                        };
                        match std::str::from_utf8(&data) {
                            Ok(text) => text.to_owned(),
                            Err(_) => return ForgeError::BadRequest("text attachments must contain valid UTF-8".to_owned()).into_response(),
                        }
                    };
                    let label = if attachment.kind == "quote" {
                        format!("Quoted from \"{}\"", attachment.filename)
                    } else {
                        attachment.filename.clone()
                    };
                    provider_attachments.push(crate::agent::ChatAttachment::Text { label, text });
                } else {
                    let storage_key = attachment.storage_key.as_deref().unwrap_or_default();
                    let data = match s.store.get(storage_key).await {
                        Ok(Some(data)) => data.bytes,
                        Ok(None) => return ForgeError::NotFound("attachment object missing".to_owned()).into_response(),
                        Err(error) => return error.into_response(),
                    };
                    let data_base64 = STANDARD.encode(data);
                    if attachment.content_type == "application/pdf" {
                        provider_attachments.push(crate::agent::ChatAttachment::Pdf {
                            filename: attachment.filename.clone(),
                            data_base64,
                        });
                    } else {
                        provider_attachments.push(crate::agent::ChatAttachment::Image {
                            media_type: attachment.content_type.clone(),
                            data_base64,
                        });
                    }
                }
            }
            let local_attachment_context = local_attachment_context(&provider_attachments);
            let response_attachment_rows = match s.db.query(
                "SELECT id, kind, filename, content_type, size_bytes, text_content FROM agent_chat_attachments WHERE message_id = ? ORDER BY created_at, id",
                &[SqlValue::from(user_message_id.as_str())],
            ).await {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let response_attachments = response_attachment_rows
                .iter()
                .map(ai_chat_attachment_json)
                .collect::<Vec<_>>();
            let lower_prompt = prompt.to_ascii_lowercase();
            if payload.attachments.is_empty()
                && (lower_prompt.contains("summarize my unread")
                    || lower_prompt.contains("summarize unread"))
            {
                let stored = match load_stored_agent_config(s.db.as_ref()).await {
                    Ok(stored) => stored,
                    Err(error) => return error.into_response(),
                };
                let config = match agent_provider_config(&stored, &s.secret_key) {
                    Ok(config) => config,
                    Err(error) => return error.into_response(),
                };
                let month_start = agent_month_start(now).await;
                let used = match s.db.query_one(
                    "SELECT COALESCE(SUM(input_tokens + output_tokens), 0) AS tokens FROM ai_usage WHERE user_id = ? AND created_at >= ?",
                    &[SqlValue::from(user.id.as_str()), SqlValue::from(month_start)],
                ).await {
                    Ok(Some(row)) => row.i64("tokens").unwrap_or(0).max(0) as u64,
                    Ok(None) => 0,
                    Err(error) => return error.into_response(),
                };
                let output_reserve = if config.provider == crate::agent::Provider::Local {
                    0
                } else {
                    u64::from(config.max_tokens)
                };
                let estimated = u64::try_from(prompt.len().div_ceil(4))
                    .unwrap_or(u64::MAX)
                    .saturating_add(output_reserve);
                if config.monthly_token_budget > 0
                    && used.saturating_add(estimated) > config.monthly_token_budget
                {
                    return ForgeError::BadRequest("monthly AI token budget reached".to_owned())
                        .into_response();
                }
                let job_id = match password::generate_opaque_token("agj") {
                    Ok(id) => id,
                    Err(error) => return error.into_response(),
                };
                if let Err(error) = s.db.execute(
                    "INSERT INTO agent_jobs (id, user_id, conversation_id, job_type, input_text, status, progress, created_at, updated_at) VALUES (?, ?, ?, 'summarize_unread', ?, 'queued', 'Queued', ?, ?)",
                    &[
                        SqlValue::from(job_id.as_str()),
                        SqlValue::from(user.id.as_str()),
                        SqlValue::from(conversation_id.as_str()),
                        SqlValue::from(prompt),
                        SqlValue::from(now),
                        SqlValue::from(now),
                    ],
                ).await {
                    return error.into_response();
                }
                let queue_payload = serde_json::json!({"kind":"agent","job_id":job_id}).to_string();
                if let Err(error) = s.queue.enqueue(
                    "agent",
                    Bytes::from(queue_payload),
                    Some(job_id.as_str()),
                ).await {
                    let _ = s.db.execute(
                        "UPDATE agent_jobs SET status = 'failed', progress = 'Queue unavailable', updated_at = ? WHERE id = ?",
                        &[SqlValue::from(now), SqlValue::from(job_id.as_str())],
                    ).await;
                    return error.into_response();
                }
                let reply = "I’m summarizing your unread mail. This will appear here when it’s ready.".to_owned();
                let assistant_message_id = match password::generate_opaque_token("agm") {
                    Ok(id) => id,
                    Err(error) => return error.into_response(),
                };
                if let Err(error) = s.db.execute(
                    "INSERT INTO agent_chat_messages (id, conversation_id, role, content, tool_trace_json, created_at) VALUES (?, ?, 'assistant', ?, '[]', ?)",
                    &[
                        SqlValue::from(assistant_message_id.as_str()),
                        SqlValue::from(conversation_id.as_str()),
                        SqlValue::from(reply.as_str()),
                        SqlValue::from(now),
                    ],
                ).await {
                    return error.into_response();
                }
                let _ = s.events.publish(RealtimeEvent {
                    topic: format!("mailbox:{mailbox_id}"),
                    event_type: "agent.progress".to_owned(),
                    payload: serde_json::json!({"job_id":job_id,"conversation_id":conversation_id,"status":"queued"}),
                    timestamp: now,
                }).await;
                return Json(serde_json::json!({
                    "reply":reply,
                    "conversation_id":conversation_id,
                    "job_id":job_id,
                    "queued":true,
                    "tool_trace":[],
                    "attachments":response_attachments,
                })).into_response();
            }
            let msg_ctx = if let Some(ref mid) = payload.message_id {
                get_message_detail_with_options(s.db.as_ref(), &scope, mid, false)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let lower = prompt.to_ascii_lowercase();
            let (mut reply, mut draft_reply) = if let Some(ref detail) = msg_ctx {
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
            let stored_config = match load_stored_agent_config(s.db.as_ref()).await {
                Ok(config) => config,
                Err(error) => return error.into_response(),
            };
            let provider_config = match agent_provider_config(&stored_config, &s.secret_key) {
                Ok(config) => config,
                Err(error) => return error.into_response(),
            };
            if provider_config.provider == crate::agent::Provider::Local
                && !local_attachment_context.is_empty()
            {
                if !reply.is_empty() {
                    reply.push_str("\n\n");
                }
                reply.push_str(&local_attachment_context);
            }
            if provider_config.provider != crate::agent::Provider::Local {
                reply.clear();
                draft_reply = None;
            }
            let month_start = agent_month_start(now).await;
            let usage = match s.db.query_one(
                "SELECT COALESCE(SUM(input_tokens + output_tokens), 0) AS tokens FROM ai_usage WHERE user_id = ? AND created_at >= ?",
                &[SqlValue::from(user.id.as_str()), SqlValue::from(month_start)],
            ).await {
                Ok(Some(row)) => row.i64("tokens").unwrap_or(0).max(0) as u64,
                Ok(None) => 0,
                Err(error) => return error.into_response(),
            };
            let output_reserve = if provider_config.provider == crate::agent::Provider::Local {
                0
            } else {
                u64::from(provider_config.max_tokens)
            };
            let attachment_token_estimate = resolved_attachments
                .iter()
                .map(estimate_resolved_attachment_tokens)
                .fold(0_u64, u64::saturating_add);
            let estimated_tokens = u64::try_from(
                prompt.len().saturating_add(instructions.len()).div_ceil(4),
            )
            .unwrap_or(u64::MAX)
            .saturating_add(attachment_token_estimate)
            .saturating_add(output_reserve);
            if provider_config.monthly_token_budget > 0
                && usage.saturating_add(estimated_tokens) > provider_config.monthly_token_budget
            {
                return ForgeError::BadRequest("monthly AI token budget reached".to_owned())
                    .into_response();
            }
            let mut tool_trace = Vec::new();
            let mut approval_card = None;
            if provider_config.provider != crate::agent::Provider::Local {
                let tools = crate::agent::tool_definitions()
                    .into_iter()
                    .filter(|tool| allowed_tools.iter().any(|name| tool["function"]["name"] == name.as_str()))
                    .collect::<Vec<_>>();
                let mut messages = Vec::new();
                let current_utc = chrono::DateTime::<Utc>::from_timestamp(now, 0).map_or_else(
                    || "unknown".to_owned(),
                    |datetime| {
                        datetime.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
                    },
                );
                let mut system = format!(
                    "You are the WASI Mailer assistant for {} in mailbox {mailbox_id}. Current UTC date/time: {current_utc}. Use only the tools provided. When the user says \"this email\" or \"this message\", use the current message context below. Use list_messages for unread or folder questions.",
                    user.display_name
                );
                if !instructions.trim().is_empty() {
                    system.push_str("\n\nMailbox instructions: ");
                    system.push_str(&instructions);
                }
                if let Some(detail) = msg_ctx.as_ref() {
                    system.push_str("\n\n");
                    system.push_str(&format!(
                        "Current message context (the email the user is viewing now; it takes precedence over earlier emails in this conversation): id {}; from {} <{}>; subject {}; body: {}",
                        detail.summary.id,
                        detail.summary.sender_name,
                        detail.summary.sender_address,
                        detail.summary.subject,
                        detail.body_text.chars().take(6_000).collect::<String>()
                    ));
                }
                if !system.is_empty() {
                    messages.push(crate::agent::ChatMessage {
                        role: "system".to_owned(),
                        content: system,
                        tool_calls: None,
                        tool_call_id: None,
                        attachments: Vec::new(),
                    });
                }
                let history = match s.db.query(
                    "SELECT id, role, content FROM agent_chat_messages WHERE conversation_id = ? AND id <> ? ORDER BY created_at DESC, CASE WHEN role = 'user' THEN 0 ELSE 1 END DESC, id DESC LIMIT 19",
                    &[SqlValue::from(conversation_id.as_str()), SqlValue::from(user_message_id.as_str())],
                ).await {
                    Ok(rows) => rows,
                    Err(error) => return error.into_response(),
                };
                let history_attachments = match s.db.query(
                    "SELECT message_id, kind, filename, text_content FROM agent_chat_attachments WHERE conversation_id = ? AND message_id <> ? ORDER BY created_at, id",
                    &[SqlValue::from(conversation_id.as_str()), SqlValue::from(user_message_id.as_str())],
                ).await {
                    Ok(rows) => rows,
                    Err(error) => return error.into_response(),
                };
                let mut attachment_names = HashMap::<String, Vec<String>>::new();
                let mut quote_attachments =
                    HashMap::<String, Vec<crate::agent::ChatAttachment>>::new();
                for attachment in &history_attachments {
                    let Some(message_id) =
                        attachment.opt_text("message_id").ok().flatten()
                    else {
                        continue;
                    };
                    let filename = attachment.text("filename").unwrap_or_default();
                    attachment_names
                        .entry(message_id.clone())
                        .or_default()
                        .push(filename.clone());
                    if attachment.text("kind").unwrap_or_default() == "quote"
                        && let Some(text) = attachment.opt_text("text_content").ok().flatten()
                    {
                        quote_attachments.entry(message_id).or_default().push(
                            crate::agent::ChatAttachment::Text {
                                label: format!("Quoted from \"{filename}\""),
                                text,
                            },
                        );
                    }
                }
                messages.extend(history.into_iter().rev().map(|row| {
                    let id = row.text("id").unwrap_or_default();
                    let mut content = row.text("content").unwrap_or_default();
                    if let Some(names) = attachment_names.get(&id)
                        && !names.is_empty()
                    {
                        content.push_str("\n\n[Attached earlier: ");
                        content.push_str(&names.join(", "));
                        content.push(']');
                    }
                    crate::agent::ChatMessage {
                        role: row.text("role").unwrap_or_else(|_| "user".to_owned()),
                        content,
                        tool_calls: None,
                        tool_call_id: None,
                        attachments: quote_attachments.get(&id).cloned().unwrap_or_default(),
                    }
                }));
                messages.push(crate::agent::ChatMessage {
                    role: "user".to_owned(),
                    content: prompt.to_owned(),
                    tool_calls: None,
                    tool_call_id: None,
                    attachments: provider_attachments,
                });
                for _ in 0..4 {
                    let input_reserve = u64::try_from(
                        messages.iter().map(|message| message.content.len()).sum::<usize>().div_ceil(4),
                    )
                    .unwrap_or(u64::MAX)
                    .saturating_add(
                        messages
                            .iter()
                            .flat_map(|message| &message.attachments)
                            .map(estimate_chat_attachment_tokens)
                            .fold(0_u64, u64::saturating_add),
                    );
                    if provider_config.monthly_token_budget > 0
                        && usage.saturating_add(input_reserve)
                            .saturating_add(u64::from(provider_config.max_tokens))
                            > provider_config.monthly_token_budget
                    {
                        return ForgeError::BadRequest("monthly AI token budget reached".to_owned())
                            .into_response();
                    }
                    let completion = match complete_agent_provider_detailed(
                        &s,
                        &provider_config,
                        &messages,
                        &tools,
                    )
                    .await
                    {
                        Ok(completion) => completion,
                        Err(failure) => {
                            let mut response = Json(serde_json::json!({
                                "error":failure.message,
                                "provider_status":failure.status,
                            }))
                            .into_response();
                            *response.status_mut() = StatusCode::BAD_GATEWAY;
                            return response;
                        }
                    };
                    let input_tokens = if completion.input_tokens == 0 {
                        input_reserve
                    } else {
                        completion.input_tokens
                    };
                    let output_tokens = if completion.output_tokens == 0 {
                        let tool_bytes = serde_json::to_vec(&completion.tool_calls)
                            .map_or(0, |encoded| encoded.len());
                        u64::try_from(
                            completion.text.len().saturating_add(tool_bytes).div_ceil(4),
                        )
                        .unwrap_or(u64::MAX)
                    } else {
                        completion.output_tokens
                    };
                    if let Err(error) = record_agent_usage(
                        s.db.as_ref(), &user.id, &provider_config.model, "chat",
                        input_tokens, output_tokens, now,
                    ).await {
                        return error.into_response();
                    }
                    if completion.tool_calls.is_empty() {
                        if !completion.text.is_empty() {
                            reply = completion.text;
                        }
                        break;
                    }
                    let requested_tools = completion
                        .tool_calls
                        .iter()
                        .map(|call| call.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    messages.push(crate::agent::ChatMessage {
                        role: "assistant".to_owned(),
                        content: if completion.text.is_empty() {
                            format!("Using tools: {requested_tools}.")
                        } else {
                            completion.text.clone()
                        },
                        tool_calls: Some(completion.tool_calls.clone()),
                        tool_call_id: None,
                        attachments: Vec::new(),
                    });
                    for call in completion.tool_calls {
                        let tool_result = if !allowed_tools.contains(&call.name) {
                            serde_json::json!({"error":"tool is not allowed for this mailbox"})
                        } else if call.name == "send_message" {
                            let send_mailbox = call.arguments["mailbox_id"]
                                .as_str()
                                .filter(|id| !id.is_empty())
                                .unwrap_or(mailbox_id.as_str());
                            if !send_scope.contains(send_mailbox) {
                                serde_json::json!({"error":"send permission denied for mailbox"})
                            } else if require_approval {
                                let approval_id = match password::generate_opaque_token("aga") {
                                    Ok(id) => id,
                                    Err(error) => return error.into_response(),
                                };
                                let mut request = call.arguments.clone();
                                request["mailbox_id"] = serde_json::Value::String(send_mailbox.to_owned());
                                let request_json = request.to_string();
                                if let Err(error) = s.db.execute(
                                    "INSERT INTO agent_send_approvals (id, user_id, conversation_id, request_json, status, created_at) VALUES (?, ?, ?, ?, 'pending', ?)",
                                    &[
                                        SqlValue::from(approval_id.as_str()),
                                        SqlValue::from(user.id.as_str()),
                                        SqlValue::from(conversation_id.as_str()),
                                        SqlValue::from(request_json.as_str()),
                                        SqlValue::from(now),
                                    ],
                                ).await {
                                    return error.into_response();
                                }
                                approval_card = Some(serde_json::json!({
                                    "id":approval_id,
                                    "to":request["to"],
                                    "subject":request["subject"],
                                    "body_text":request["body_text"],
                                }));
                                serde_json::json!({"approval_required":true,"approval_id":approval_id})
                            } else {
                                let mut request = call.arguments.clone();
                                request["mailbox_id"] = serde_json::Value::String(send_mailbox.to_owned());
                                let input: SendInput = match serde_json::from_value(request) {
                                    Ok(input) => input,
                                    Err(_) => return ForgeError::BadRequest("invalid send tool arguments".to_owned()).into_response(),
                                };
                                match send_message(
                                    s.db.as_ref(), s.store.as_ref(), s.transport_resolver.as_ref(),
                                    &send_scope, &input, now,
                                ).await {
                                    Ok(result) => serde_json::json!({"sent":true,"message_id":result.id}),
                                    Err(error) => serde_json::json!({"error":error.public_message()}),
                                }
                            }
                        } else {
                            match crate::agent::execute_tool(
                                &call.name,
                                &call.arguments,
                                s.db.as_ref(),
                                s.store.as_ref(),
                                &scope,
                                &send_scope,
                                &user.id,
                                now,
                            ).await {
                                Ok(value) => value,
                                Err(error) => serde_json::json!({"error":error.public_message()}),
                            }
                        };
                        let tool_result_text = tool_result.to_string();
                        tool_trace.push(serde_json::json!({
                            "name":call.name,"arguments":call.arguments,"result":tool_result
                        }));
                        messages.push(crate::agent::ChatMessage {
                            role: "tool".to_owned(),
                            content: tool_result_text.chars().take(6_000).collect::<String>(),
                            tool_calls: None,
                            tool_call_id: Some(call.id.clone()),
                            attachments: Vec::new(),
                        });
                        let _ = s.events.publish(RealtimeEvent {
                            topic: format!("mailbox:{mailbox_id}"),
                            event_type: "agent.progress".to_owned(),
                            payload: serde_json::json!({"conversation_id":conversation_id,"tool":call.name}),
                            timestamp: now,
                        }).await;
                    }
                }
                if reply.trim().is_empty() {
                    let mut response = Json(serde_json::json!({
                        "error":"Provider did not return a final response.",
                        "provider_status":null,
                    }))
                    .into_response();
                    *response.status_mut() = StatusCode::BAD_GATEWAY;
                    return response;
                }
            } else {
                let input_tokens = u64::try_from(prompt.len().div_ceil(4)).unwrap_or(0);
                let output_tokens = u64::try_from(reply.len().div_ceil(4)).unwrap_or(0);
                if let Err(error) = record_agent_usage(
                    s.db.as_ref(), &user.id, "local-deterministic", "chat",
                    input_tokens, output_tokens, now,
                ).await {
                    return error.into_response();
                }
            }
            let tool_trace_json = serde_json::to_string(&tool_trace).unwrap_or_else(|_| "[]".to_owned());
            if let Err(error) = s.db.execute(
                "INSERT INTO agent_chat_messages (id, conversation_id, role, content, tool_trace_json, created_at) VALUES (?, ?, 'assistant', ?, ?, ?)",
                &[
                    SqlValue::from(password::generate_opaque_token("agm").unwrap_or_default().as_str()),
                    SqlValue::from(conversation_id.as_str()),
                    SqlValue::from(reply.as_str()),
                    SqlValue::from(tool_trace_json.as_str()),
                    SqlValue::from(now),
                ],
            ).await {
                return error.into_response();
            }
            if let Err(error) = s.db.execute(
                "UPDATE agent_conversations SET updated_at = ? WHERE id = ? AND user_id = ?",
                &[SqlValue::from(now), SqlValue::from(conversation_id.as_str()), SqlValue::from(user.id.as_str())],
            ).await {
                return error.into_response();
            }
            Json(serde_json::json!({
                "reply": reply,
                "draft_reply": draft_reply,
                "conversation_id": conversation_id,
                "tool_trace": tool_trace,
                "approval": approval_card,
                "attachments": response_attachments,
            }))
            .into_response()
            }
            .await;
            if !chat_response.status().is_success()
                && !resolved_attachments.is_empty()
                && let Err(error) =
                    cleanup_failed_ai_chat_attachments(s.db.as_ref(), &user_message_id).await
            {
                return error.into_response();
            }
            chat_response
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
                Ok(false) => ForgeError::NotFound("contact not found".to_owned()).into_response(),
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

    // Booking event type management.
    let s = Arc::clone(&state);
    let router = router.put("/api/calendar/booking-slug", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            #[derive(Deserialize)]
            struct SlugInput {
                slug: String,
            }
            let input: SlugInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let slug = input.slug.trim();
            if !(2..=80).contains(&slug.len())
                || !slug
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
                || slug.starts_with('-')
                || slug.ends_with('-')
            {
                return ForgeError::BadRequest(
                    "slug must use lowercase letters, numbers, and hyphens".to_owned(),
                )
                .into_response();
            }
            match s
                .db
                .query_one(
                    "SELECT id FROM users WHERE booking_slug = ? AND id <> ?",
                    &[
                        wasi_forge::db::SqlValue::from(slug),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                Ok(Some(_)) => {
                    return ForgeError::Conflict("booking URL is already in use".to_owned())
                        .into_response();
                }
                Err(error) => return error.into_response(),
                Ok(None) => {}
            }
            match s
                .db
                .execute(
                    "UPDATE users SET booking_slug = ? WHERE id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(slug),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                Ok(_) => Json(serde_json::json!({"slug":slug})).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/calendar/booking-events", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            match list_booking_events(s.db.as_ref(), &user.id).await {
                Ok(events) => Json(serde_json::json!({"events":events})).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/calendar/booking-events", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: BookingEventInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match save_booking_event(s.db.as_ref(), &user.id, None, &input, s.clock.now_unix())
                .await
            {
                Ok(event) => {
                    let mut response = Json(event).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/calendar/booking-events/:id", move |req| {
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
            let input: BookingEventInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match save_booking_event(
                s.db.as_ref(),
                &user.id,
                Some(&id),
                &input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(event) => Json(event).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/calendar/booking-events/:id", move |req| {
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
            match delete_booking_event(s.db.as_ref(), &user.id, &id).await {
                Ok(true) => Json(serde_json::json!({"deleted":true})).into_response(),
                Ok(false) => {
                    ForgeError::NotFound("booking event not found".to_owned()).into_response()
                }
                Err(error) => error.into_response(),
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

    let s = Arc::clone(&state);
    let router = router.post("/api/calendar/events/:id/reminder", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Debug, Deserialize)]
            struct ReminderInput {
                reminder_minutes: u8,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: ReminderInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            if !matches!(input.reminder_minutes, 0 | 5 | 10 | 30 | 60) {
                let mut response = Json(
                    serde_json::json!({"error":"reminder_minutes must be 0, 5, 10, 30, or 60"}),
                )
                .into_response();
                *response.status_mut() = StatusCode::UNPROCESSABLE_ENTITY;
                return response;
            }
            match s
                .db
                .execute(
                    "UPDATE calendar_events
                     SET reminder_minutes = ?, reminder_sent_at = NULL, updated_at = ?
                     WHERE id = ? AND user_id = ?",
                    &[
                        SqlValue::from(i64::from(input.reminder_minutes)),
                        SqlValue::from(s.clock.now_unix()),
                        SqlValue::from(id.as_str()),
                        SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                Ok(0) => {
                    ForgeError::NotFound("calendar event not found".to_owned()).into_response()
                }
                Ok(_) => Json(serde_json::json!({"updated":true})).into_response(),
                Err(error) => error.into_response(),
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
                    ForgeError::NotFound("calendar event not found".to_owned()).into_response()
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

    let s = Arc::clone(&state);
    let router = router.post("/api/settings/password", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct ChangePassword {
                current_password: String,
                new_password: String,
                confirm_password: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: ChangePassword = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("password", "invalid JSON payload"),
            };
            if input.new_password.chars().count() < 12 {
                return settings_validation_response(
                    "new_password",
                    "must contain at least 12 characters",
                );
            }
            if input.new_password != input.confirm_password {
                return settings_validation_response(
                    "confirm_password",
                    "does not match the new password",
                );
            }
            let auth = match s
                .db
                .query_one(
                    "SELECT password_hash FROM users WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => match row.text("password_hash") {
                    Ok(hash) => hash,
                    Err(error) => return error.into_response(),
                },
                Ok(None) => {
                    return ForgeError::NotFound("user not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            match password::verify_password(&input.current_password, &auth) {
                Ok(true) => {}
                Ok(false) => {
                    return ForgeError::Unauthorized("current password is incorrect".to_owned())
                        .into_response();
                }
                Err(error) => return error.into_response(),
            }
            let hash = match password::hash_password(&input.new_password, 12) {
                Ok(hash) => hash,
                Err(error) => return error.into_response(),
            };
            if let Err(error) =
                s.db.execute(
                    "UPDATE users SET password_hash = ? WHERE id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(hash.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            let current_token = req.cookie(DEFAULT_SESSION_COOKIE).unwrap_or_default();
            let current_hash = password::hash_token_sha256(&current_token);
            if let Err(error) =
                s.db.execute(
                    "DELETE FROM sessions WHERE user_id = ? AND token_hash <> ?",
                    &[
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                        wasi_forge::db::SqlValue::from(current_hash.as_str()),
                    ],
                )
                .await
            {
                return error.into_response();
            }
            audit_request(
                &s,
                &req,
                Some(&user.id),
                "settings.password.change",
                Some(("user", &user.id)),
                serde_json::json!({}),
            )
            .await;
            Json(serde_json::json!({ "changed": true, "other_sessions_revoked": true }))
                .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/settings/sessions", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let current_hash = req
                .cookie(DEFAULT_SESSION_COOKIE)
                .map(|token| password::hash_token_sha256(&token));
            let rows = match s
                .db
                .query(
                    "SELECT id, user_agent, ip, created_at, last_seen_at, token_hash
                 FROM sessions WHERE user_id = ? ORDER BY last_seen_at DESC",
                    &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                )
                .await
            {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let sessions: Vec<serde_json::Value> = rows.into_iter().map(|row| {
                let agent = row.opt_text("user_agent").ok().flatten().unwrap_or_default();
                let device = if agent.contains("Firefox") { "Firefox" }
                    else if agent.contains("Edg/") { "Edge" }
                    else if agent.contains("Chrome") { "Chrome" }
                    else if agent.contains("Safari") { "Safari" }
                    else { "Unknown browser" };
                let platform = if agent.contains("Windows") { "Windows" }
                    else if agent.contains("Macintosh") || agent.contains("Mac OS") { "macOS" }
                    else if agent.contains("Android") { "Android" }
                    else if agent.contains("iPhone") || agent.contains("iPad") { "iOS" }
                    else if agent.contains("Linux") { "Linux" }
                    else { "Unknown device" };
                serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "device": format!("{device} · {platform}"),
                    "user_agent": agent,
                    "ip": row.opt_text("ip").ok().flatten(),
                    "created_at": row.i64("created_at").unwrap_or_default(),
                    "last_seen_at": row.opt_i64("last_seen_at").ok().flatten(),
                    "is_current": current_hash.as_deref() == row.text("token_hash").ok().as_deref()
                })
            }).collect();
            Json(serde_json::json!({ "sessions": sessions })).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/settings/sessions/:id", move |req| {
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
            match s
                .db
                .execute(
                    "DELETE FROM sessions WHERE id = ? AND user_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                Ok(0) => ForgeError::NotFound("session not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "settings.session.revoke",
                        Some(("session", &id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(serde_json::json!({ "revoked": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/settings/sessions/revoke-others", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let Some(token) = req.cookie(DEFAULT_SESSION_COOKIE) else {
                return ForgeError::Unauthorized("cookie session required".to_owned())
                    .into_response();
            };
            let hash = password::hash_token_sha256(&token);
            match s
                .db
                .execute(
                    "DELETE FROM sessions WHERE user_id = ? AND token_hash <> ?",
                    &[
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                        wasi_forge::db::SqlValue::from(hash.as_str()),
                    ],
                )
                .await
            {
                Ok(count) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "settings.sessions.revoke_others",
                        Some(("user", &user.id)),
                        serde_json::json!({ "count": count }),
                    )
                    .await;
                    Json(serde_json::json!({ "revoked": count })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/mfa/status", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            match s.db.query_one(
                "SELECT enabled FROM user_mfa WHERE user_id = ?",
                &[wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(row) => Json(serde_json::json!({ "enabled": row.is_some_and(|row| row.bool("enabled").unwrap_or(false)) })).into_response(),
                Err(error) => error.into_response(),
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
                Ok(enr) => {
                    let qr = match qr_svg(&enr.otpauth_uri) {
                        Ok(qr) => qr,
                        Err(error) => return error.into_response(),
                    };
                    Json(serde_json::json!({
                        "secret_b32": enr.secret_b32,
                        "otpauth_uri": enr.otpauth_uri,
                        "recovery_codes": enr.recovery_codes,
                        "qr_svg": qr
                    }))
                    .into_response()
                }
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
                Ok(false) => {
                    ForgeError::Unauthorized("invalid totp code".to_owned()).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/mfa/totp/disable", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct CodeBody {
                code: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let body: CodeBody = match req.json() {
                Ok(body) => body,
                Err(_) => {
                    return settings_validation_response("code", "verification code is required");
                }
            };
            match verify_mfa_or_recovery(s.db.as_ref(), &user.id, &body.code, s.clock.now_unix())
                .await
            {
                Ok(true) => {
                    if let Err(error) =
                        s.db.execute(
                            "DELETE FROM user_mfa WHERE user_id = ?",
                            &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                        )
                        .await
                    {
                        return error.into_response();
                    }
                    if let Err(error) =
                        s.db.execute(
                            "DELETE FROM mfa_recovery_codes WHERE user_id = ?",
                            &[wasi_forge::db::SqlValue::from(user.id.as_str())],
                        )
                        .await
                    {
                        return error.into_response();
                    }
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "settings.mfa.disable",
                        Some(("user", &user.id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(serde_json::json!({ "enabled": false })).into_response()
                }
                Ok(false) => {
                    ForgeError::Unauthorized("invalid verification code".to_owned()).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/mfa/totp/recovery-codes", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct CodeBody {
                code: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let body: CodeBody = match req.json() {
                Ok(body) => body,
                Err(_) => {
                    return settings_validation_response("code", "verification code is required");
                }
            };
            match verify_mfa_or_recovery(s.db.as_ref(), &user.id, &body.code, s.clock.now_unix())
                .await
            {
                Ok(true) => match regenerate_recovery_codes(s.db.as_ref(), &user.id).await {
                    Ok(codes) => {
                        audit_request(
                            &s,
                            &req,
                            Some(&user.id),
                            "settings.mfa.recovery_codes.regenerate",
                            Some(("user", &user.id)),
                            serde_json::json!({}),
                        )
                        .await;
                        Json(serde_json::json!({ "recovery_codes": codes })).into_response()
                    }
                    Err(error) => error.into_response(),
                },
                Ok(false) => {
                    ForgeError::Unauthorized("invalid verification code".to_owned()).into_response()
                }
                Err(error) => error.into_response(),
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
                Ok(false) => {
                    ForgeError::Unauthorized("invalid mfa code".to_owned()).into_response()
                }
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

    let s = Arc::clone(&state);
    let router = router.put("/api/passkeys/:credential_id", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct RenamePasskey {
                label: String,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let credential_id = match req.path_params().require("credential_id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let body: RenamePasskey = match req.json() {
                Ok(body) => body,
                Err(_) => return settings_validation_response("label", "invalid JSON payload"),
            };
            let label = body.label.trim();
            if label.is_empty() || label.len() > 80 {
                return settings_validation_response(
                    "label",
                    "must be between 1 and 80 characters",
                );
            }
            match s.db.execute(
                "UPDATE passkey_credentials SET label = ? WHERE credential_id = ? AND user_id = ?",
                &[
                    wasi_forge::db::SqlValue::from(label),
                    wasi_forge::db::SqlValue::from(credential_id.as_str()),
                    wasi_forge::db::SqlValue::from(user.id.as_str()),
                ],
            ).await {
                Ok(0) => ForgeError::NotFound("passkey not found".to_owned()).into_response(),
                Ok(_) => Json(serde_json::json!({ "renamed": true })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/passkeys/:credential_id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let credential_id = match req.path_params().require("credential_id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .execute(
                    "DELETE FROM passkey_credentials WHERE credential_id = ? AND user_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(credential_id.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                Ok(0) => ForgeError::NotFound("passkey not found".to_owned()).into_response(),
                Ok(_) => Json(serde_json::json!({ "deleted": true })).into_response(),
                Err(error) => error.into_response(),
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
            let parent_id = req
                .headers()
                .get("x-drive-folder")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let body = req.body().clone();
            match upload_drive_file_in_folder(
                s.db.as_ref(),
                s.store.as_ref(),
                &user.id,
                parent_id.as_deref(),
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

    let s = Arc::clone(&state);
    let router = router.put("/api/drive/files/:id/move", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct MoveInput {
                parent_id: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: MoveInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match move_drive_file(s.db.as_ref(), &user.id, &id, input.parent_id.as_deref()).await {
                Ok(true) => Json(serde_json::json!({"moved":true})).into_response(),
                Ok(false) => {
                    ForgeError::NotFound("drive file not found".to_owned()).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    // GET /api/drive/files/:id?disposition=inline|attachment
    let s = Arc::clone(&state);
    let router = router.put("/api/drive/files/:id", move |req| {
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
            let content_type = req
                .headers()
                .get("content-type")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("application/octet-stream")
                .to_owned();
            match replace_drive_file(
                s.db.as_ref(),
                s.store.as_ref(),
                &user.id,
                &id,
                req.body().clone(),
                &content_type,
            )
            .await
            {
                Ok(true) => Json(serde_json::json!({"updated":true})).into_response(),
                Ok(false) => {
                    ForgeError::NotFound("drive file not found".to_owned()).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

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
                Ok(None) => ForgeError::NotFound("drive file not found".to_owned()).into_response(),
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
                Ok(false) => {
                    ForgeError::NotFound("drive file not found".to_owned()).into_response()
                }
                Err(e) => e.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/drive/uploads", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct UploadInput {
                filename: String,
                content_type: Option<String>,
                size_bytes: usize,
                parent_id: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: UploadInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match start_drive_upload(
                s.db.as_ref(),
                &user.id,
                input.parent_id.as_deref(),
                &input.filename,
                input
                    .content_type
                    .as_deref()
                    .unwrap_or("application/octet-stream"),
                input.size_bytes,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(plan) => {
                    let mut response = Json(plan).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/drive/uploads/:id/parts/:part", move |req| {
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
            let part = match req
                .path_params()
                .require("part")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
            {
                Some(part) => part,
                None => {
                    return ForgeError::BadRequest("part number must be an integer".to_owned())
                        .into_response();
                }
            };
            match store_drive_upload_part(
                s.db.as_ref(),
                s.store.as_ref(),
                &user.id,
                &id,
                part,
                req.body().clone(),
                s.clock.now_unix(),
            )
            .await
            {
                Ok(()) => Json(serde_json::json!({"stored":true,"part":part})).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/drive/uploads/:id/complete", move |req| {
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
            match complete_drive_upload(
                s.db.as_ref(),
                s.store.as_ref(),
                &user.id,
                &id,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(file) => {
                    let mut response = Json(file).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/drive/uploads/:id", move |req| {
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
            match cancel_drive_upload(s.db.as_ref(), s.store.as_ref(), &user.id, &id).await {
                Ok(true) => Json(serde_json::json!({"cancelled":true})).into_response(),
                Ok(false) => ForgeError::NotFound("upload not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/drive/bulk", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct BulkInput {
                action: String,
                file_ids: Vec<String>,
                parent_id: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: BulkInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            if input.file_ids.is_empty() || input.file_ids.len() > 100 {
                return ForgeError::BadRequest("select between 1 and 100 files".to_owned())
                    .into_response();
            }
            for id in &input.file_ids {
                let result = match input.action.as_str() {
                    "delete" => {
                        match delete_drive_file(s.db.as_ref(), s.store.as_ref(), &user.id, id).await
                        {
                            Ok(true) => Ok(()),
                            Ok(false) => {
                                Err(ForgeError::NotFound("drive file not found".to_owned()))
                            }
                            Err(error) => Err(error),
                        }
                    }
                    "move" => match move_drive_file(
                        s.db.as_ref(),
                        &user.id,
                        id,
                        input.parent_id.as_deref(),
                    )
                    .await
                    {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(ForgeError::NotFound("drive file not found".to_owned())),
                        Err(error) => Err(error),
                    },
                    _ => {
                        return ForgeError::BadRequest("action must be move or delete".to_owned())
                            .into_response();
                    }
                };
                if let Err(error) = result {
                    return error.into_response();
                }
            }
            Json(serde_json::json!({"updated":input.file_ids.len()})).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/drive/bulk.zip", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct ZipInput {
                file_ids: Vec<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: ZipInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match zip_drive_files(s.db.as_ref(), s.store.as_ref(), &user.id, &input.file_ids).await
            {
                Ok(body) => Binary {
                    content_type: "application/zip".to_owned(),
                    body,
                    content_disposition: Some(
                        "attachment; filename=\"drive-files.zip\"".to_owned(),
                    ),
                }
                .into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/drive/folders", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct FolderQuery {
                parent_id: Option<String>,
                all: Option<bool>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let query: FolderQuery = req.query().unwrap_or_default();
            let result = if query.all.unwrap_or(false) {
                list_all_drive_folders(s.db.as_ref(), &user.id).await
            } else {
                list_drive_folders(s.db.as_ref(), &user.id, query.parent_id.as_deref()).await
            };
            match result {
                Ok(folders) => Json(serde_json::json!({"folders":folders})).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/drive/folders", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct CreateFolderInput {
                name: String,
                parent_id: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: CreateFolderInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match create_drive_folder(
                s.db.as_ref(),
                &user.id,
                input.parent_id.as_deref(),
                &input.name,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(folder) => {
                    let mut response = Json(folder).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.put("/api/drive/folders/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct UpdateFolderInput {
                name: String,
                parent_id: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: UpdateFolderInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match update_drive_folder(
                s.db.as_ref(),
                &user.id,
                &id,
                input.parent_id.as_deref(),
                &input.name,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(true) => Json(serde_json::json!({"updated":true})).into_response(),
                Ok(false) => {
                    ForgeError::NotFound("drive folder not found".to_owned()).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/drive/folders/:id", move |req| {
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
            match delete_drive_folder(s.db.as_ref(), &user.id, &id).await {
                Ok(true) => Json(serde_json::json!({"deleted":true})).into_response(),
                Ok(false) => {
                    ForgeError::NotFound("drive folder not found".to_owned()).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/drive/users", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            match s.db.query(
                "SELECT id, display_name, email FROM users WHERE disabled = FALSE AND id <> ? ORDER BY display_name",
                &[wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(rows) => {
                    let users = rows.into_iter().map(|row| serde_json::json!({
                        "id": row.text("id").unwrap_or_default(),
                        "display_name": row.text("display_name").unwrap_or_default(),
                        "email": row.text("email").unwrap_or_default(),
                    })).collect::<Vec<_>>();
                    Json(serde_json::json!({"users":users})).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/drive/files/:id/shares", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let file_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s.db.query_one("SELECT id FROM drive_files WHERE id = ? AND user_id = ?", &[wasi_forge::db::SqlValue::from(file_id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str())]).await {
                Ok(Some(_)) => {}
                Ok(None) => return ForgeError::NotFound("drive file not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            }
            let workspace_rows = match s.db.query(
                "SELECT p.id, p.shared_with_user_id, u.display_name, u.email, p.permission, p.created_at FROM drive_permissions p JOIN users u ON u.id = p.shared_with_user_id WHERE p.file_id = ? AND p.owner_user_id = ? ORDER BY u.display_name",
                &[wasi_forge::db::SqlValue::from(file_id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let public_rows = match s.db.query(
                "SELECT id, expires_at, download_count, created_at, password_hash FROM drive_public_shares WHERE file_id = ? AND user_id = ? ORDER BY created_at DESC",
                &[wasi_forge::db::SqlValue::from(file_id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let users = workspace_rows.into_iter().map(|row| serde_json::json!({
                "id": row.text("id").unwrap_or_default(),
                "user_id": row.text("shared_with_user_id").unwrap_or_default(),
                "display_name": row.text("display_name").unwrap_or_default(),
                "email": row.text("email").unwrap_or_default(),
                "permission": row.text("permission").unwrap_or_default(),
            })).collect::<Vec<_>>();
            let public = public_rows.into_iter().map(|row| serde_json::json!({
                "id": row.text("id").unwrap_or_default(),
                "expires_at": row.opt_i64("expires_at").ok().flatten(),
                "download_count": row.i64("download_count").unwrap_or(0),
                "password_protected": row.opt_text("password_hash").ok().flatten().is_some(),
            })).collect::<Vec<_>>();
            Json(serde_json::json!({"workspace":users,"public":public})).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/drive/files/:id/shares", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct ShareInput {
                visibility: String,
                user_id: Option<String>,
                permission: Option<String>,
                expires_at: Option<i64>,
                password: Option<String>,
            }
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let file_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: ShareInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match input.visibility.as_str() {
                "public" => match create_public_drive_share(
                    s.db.as_ref(),
                    &user.id,
                    &file_id,
                    input.expires_at,
                    input.password.as_deref(),
                    s.clock.now_unix(),
                )
                .await
                {
                    Ok(token) => {
                        Json(serde_json::json!({"url":format!("/s/{token}"),"token":token}))
                            .into_response()
                    }
                    Err(error) => error.into_response(),
                },
                "workspace" => {
                    let Some(recipient) = input.user_id else {
                        return ForgeError::BadRequest("choose a workspace user".to_owned())
                            .into_response();
                    };
                    match grant_drive_file_access(
                        s.db.as_ref(),
                        &user.id,
                        &recipient,
                        &file_id,
                        input.permission.as_deref().unwrap_or("read"),
                        s.clock.now_unix(),
                    )
                    .await
                    {
                        Ok(id) => Json(serde_json::json!({"id":id})).into_response(),
                        Err(error) => error.into_response(),
                    }
                }
                _ => ForgeError::BadRequest("visibility must be public or workspace".to_owned())
                    .into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.delete("/api/drive/shares/:id", move |req| {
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
            let removed =
                s.db.execute(
                    "DELETE FROM drive_permissions WHERE id = ? AND owner_user_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await;
            match removed {
                Ok(0) => match s
                    .db
                    .execute(
                        "DELETE FROM drive_public_shares WHERE id = ? AND user_id = ?",
                        &[
                            wasi_forge::db::SqlValue::from(id.as_str()),
                            wasi_forge::db::SqlValue::from(user.id.as_str()),
                        ],
                    )
                    .await
                {
                    Ok(0) => {
                        ForgeError::NotFound("drive share not found".to_owned()).into_response()
                    }
                    Ok(_) => Json(serde_json::json!({"deleted":true})).into_response(),
                    Err(error) => error.into_response(),
                },
                Ok(_) => Json(serde_json::json!({"deleted":true})).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/s/:token", move |req| {
        let s = Arc::clone(&s);
        async move {
            let token = match req.path_params().require("token") {
                Ok(token) => token.to_owned(),
                Err(error) => return error.into_response(),
            };
            let share = match find_public_drive_share(s.db.as_ref(), &token, s.clock.now_unix()).await {
                Ok(Some(share)) => share,
                Ok(None) => return ForgeError::NotFound("share link not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            let title = html_escape::encode_text(&share.file.filename);
            let body = if share.password_protected {
                format!(r#"<form method="post" action="/s/{token}/download"><label>Password<input name="password" type="password" required></label><button type="submit" class="ico-btn accent-pill" title="Unlock and download" aria-label="Unlock and download"><svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" y1="15" x2="12" y2="3"/></svg></button></form>"#)
            } else {
                let preview = if !is_safe_inline_mime(&share.file.content_type) {
                    "<p>Preview is unavailable for this file type.</p>".to_owned()
                } else {
                    let mime = share
                        .file
                        .content_type
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase();
                    let preview_path = format!("/s/{token}/preview");
                    let preview_url = html_escape::encode_text(&preview_path);
                    match mime.as_str() {
                        "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif" => {
                            format!(
                                r#"<img class="public-share-preview" src="{preview_url}" alt="{title}">"#
                            )
                        }
                        "text/plain" | "text/csv" | "text/markdown" | "application/json" => {
                            if share.file.size_bytes > 64 * 1024 {
                                format!(
                                    r#"<p>File is too large for an inline text preview. <a href="{preview_url}" target="_blank" rel="noopener">Open preview</a></p>"#
                                )
                            } else {
                                let (_, bytes) = match preview_public_drive_share(
                                    s.db.as_ref(),
                                    s.store.as_ref(),
                                    &token,
                                    s.clock.now_unix(),
                                )
                                .await
                                {
                                    Ok(Some(preview)) => preview,
                                    Ok(None) => {
                                        return ForgeError::NotFound(
                                            "share preview not found".to_owned(),
                                        )
                                        .into_response();
                                    }
                                    Err(error) => return error.into_response(),
                                };
                                let preview_bytes = &bytes[..bytes.len().min(32 * 1024)];
                                let text = String::from_utf8_lossy(preview_bytes);
                                let text = html_escape::encode_text(&text);
                                let truncated = if bytes.len() > preview_bytes.len() {
                                    "\n\n(Preview truncated)"
                                } else {
                                    ""
                                };
                                format!(
                                    r#"<pre class="public-share-text-preview">{text}{truncated}</pre>"#
                                )
                            }
                        }
                        "audio/mpeg" | "audio/wav" | "audio/ogg" => format!(
                            r#"<audio class="public-share-preview" controls preload="metadata" src="{preview_url}"></audio>"#
                        ),
                        "video/mp4" | "video/webm" => format!(
                            r#"<video class="public-share-preview" controls preload="metadata" src="{preview_url}"></video>"#
                        ),
                        _ => format!(
                            r#"<p>Open the preview in a new tab: <a href="{preview_url}" target="_blank" rel="noopener">Open preview</a></p>"#
                        ),
                    }
                };
                format!(r#"{preview}<a href="/s/{token}/download">Download</a>"#)
            };
            Html(format!(
                r#"<!doctype html>
<html lang="en" data-theme="dark">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width,initial-scale=1">
  <title>{title} · Shared file</title>
  <link rel="stylesheet" href="/static/app.css">
</head>
<body>
  <main class="public-share-page">
    <h1>{title}</h1>
    <p>{size}</p>
    {body}
  </main>
  <script src="/static/app.js" defer></script>
</body>
</html>"#,
                size = crate::views::shell::format_bytes(share.file.size_bytes),
            ))
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/s/:token/preview", move |req| {
        let s = Arc::clone(&s);
        async move {
            let token = match req.path_params().require("token") {
                Ok(token) => token.to_owned(),
                Err(error) => return error.into_response(),
            };
            match preview_public_drive_share(
                s.db.as_ref(),
                s.store.as_ref(),
                &token,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(Some((file, body))) if is_safe_inline_mime(&file.content_type) => Binary {
                    content_type: file.content_type,
                    body,
                    content_disposition: Some("inline".to_owned()),
                }
                .into_response(),
                Ok(Some(_)) => {
                    ForgeError::Forbidden("preview is unavailable for this file type".to_owned())
                        .into_response()
                }
                Ok(None) => ForgeError::NotFound("share link not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/s/:token/download", move |req| {
        let s = Arc::clone(&s);
        async move {
            let token = match req.path_params().require("token") {
                Ok(token) => token.to_owned(),
                Err(error) => return error.into_response(),
            };
            match download_public_drive_share(
                s.db.as_ref(),
                s.store.as_ref(),
                &token,
                s.clock.now_unix(),
                None,
            )
            .await
            {
                Ok(Some((file, body))) => Binary {
                    content_type: file.content_type,
                    body,
                    content_disposition: Some(format!(
                        "attachment; filename=\"{}\"",
                        file.filename.replace(['"', '\r', '\n', '\\'], "_")
                    )),
                }
                .into_response(),
                Ok(None) => ForgeError::NotFound("share link not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/s/:token/download", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct SharePassword {
                password: String,
            }
            let token = match req.path_params().require("token") {
                Ok(token) => token.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: SharePassword = match req.form() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            match download_public_drive_share(
                s.db.as_ref(),
                s.store.as_ref(),
                &token,
                s.clock.now_unix(),
                Some(&input.password),
            )
            .await
            {
                Ok(Some((file, body))) => Binary {
                    content_type: file.content_type,
                    body,
                    content_disposition: Some(format!(
                        "attachment; filename=\"{}\"",
                        file.filename.replace(['"', '\r', '\n', '\\'], "_")
                    )),
                }
                .into_response(),
                Ok(None) => ForgeError::NotFound("share link not found".to_owned()).into_response(),
                Err(error) => error.into_response(),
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

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/backups/settings", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            match crate::backup::load_backup_settings(s.db.as_ref()).await {
                Ok(settings) => Json(settings).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/backups/settings", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let mut settings: crate::backup::BackupSettings = match req.json() {
                Ok(settings) => settings,
                Err(error) => return error.into_response(),
            };
            settings.retention_days = settings.retention_days.clamp(1, 3_650);
            settings.daily = true;
            match crate::backup::save_backup_settings(
                s.db.as_ref(),
                &settings,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(()) => {
                    audit_request(&s, &req, Some(&actor.id), "backup.settings.update", None, serde_json::json!({ "enabled": settings.enabled, "retention_days": settings.retention_days })).await;
                    Json(settings).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/backups", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            match s.db.query(
                "SELECT id, status, checksum, size_bytes, error, created_at, completed_at FROM backup_jobs ORDER BY created_at DESC LIMIT 100",
                &[],
            ).await {
                Ok(rows) => Json(serde_json::json!({ "backups": rows.into_iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "status": row.text("status").unwrap_or_default(),
                    "checksum": row.opt_text("checksum").ok().flatten(),
                    "size_bytes": row.opt_i64("size_bytes").ok().flatten(),
                    "error": row.opt_text("error").ok().flatten(),
                    "created_at": row.i64("created_at").unwrap_or(0),
                    "completed_at": row.opt_i64("completed_at").ok().flatten(),
                })).collect::<Vec<_>>() })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/backups", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            match crate::backup::create_backup_job(
                s.db.as_ref(),
                s.store.as_ref(),
                Some(&actor.id),
                s.clock.now_unix(),
            )
            .await
            {
                Ok(job) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "backup.create",
                        Some(("backup", &job.id)),
                        serde_json::json!({ "size_bytes": job.size_bytes }),
                    )
                    .await;
                    let mut response = Json(job).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/backups/:id/download", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let row = match s
                .db
                .query_one(
                    "SELECT storage_key FROM backup_jobs WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return ForgeError::NotFound("backup not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            let key = match row.opt_text("storage_key") {
                Ok(Some(key)) => key,
                Ok(None) => {
                    return ForgeError::NotFound("backup file not found".to_owned())
                        .into_response();
                }
                Err(error) => return error.into_response(),
            };
            match s.store.get(&key).await {
                Ok(Some(object)) => Binary {
                    content_type: "application/json".to_owned(),
                    body: object.bytes,
                    content_disposition: Some(format!("attachment; filename=\"backup-{id}.json\"")),
                }
                .into_response(),
                Ok(None) => {
                    ForgeError::NotFound("backup file not found".to_owned()).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/backups/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let row = match s
                .db
                .query_one(
                    "SELECT storage_key FROM backup_jobs WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(Some(row)) => row,
                Ok(None) => {
                    return ForgeError::NotFound("backup not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            if let Ok(Some(key)) = row.opt_text("storage_key")
                && let Err(error) = s.store.delete(&key).await
            {
                return error.into_response();
            }
            match s
                .db
                .execute(
                    "DELETE FROM backup_jobs WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "backup.delete",
                        Some(("backup", &id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(serde_json::json!({ "deleted": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/backups/restore/dry-run", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let doc: BackupDocument = match req.json() {
                Ok(doc) => doc,
                Err(error) => return error.into_response(),
            };
            match crate::backup::preview_backup(&doc) {
                Ok(tables) => {
                    let total_rows = tables.values().sum::<usize>();
                    Json(serde_json::json!({
                        "format_version": doc.format_version,
                        "exported_at": doc.exported_at,
                        "tables": tables,
                        "total_rows": total_rows
                    }))
                    .into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/backups/restore", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct RestoreInput {
                document: BackupDocument,
                confirm: bool,
            }
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let input: RestoreInput = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            if !input.confirm {
                return settings_validation_response(
                    "confirm",
                    "restore requires explicit confirmation",
                );
            }
            if let Err(error) = crate::backup::preview_backup(&input.document) {
                return error.into_response();
            }
            match restore_backup(s.db.as_ref(), &actor, &input.document).await {
                Ok(restored_rows) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "backup.restore",
                        None,
                        serde_json::json!({ "restored_rows": restored_rows }),
                    )
                    .await;
                    Json(serde_json::json!({ "restored_rows": restored_rows })).into_response()
                }
                Err(error) => error.into_response(),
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

    // Chunked import jobs. Sources are retained in object storage and never in the database.
    let s = Arc::clone(&state);
    let router = router.get("/api/import/jobs", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            match s.db.query(
                "SELECT id, mailbox_id, source, status, filename, progress, error, cursor, total, imported, skipped, failed, created_at, updated_at
                 FROM import_jobs WHERE user_id = ? ORDER BY created_at DESC",
                &[wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await {
                Ok(rows) => Json(serde_json::json!({ "jobs": rows.into_iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(), "mailbox_id": row.text("mailbox_id").unwrap_or_default(),
                    "source": row.text("source").unwrap_or_default(), "status": row.text("status").unwrap_or_default(),
                    "filename": row.opt_text("filename").ok().flatten(), "progress": row.i64("progress").unwrap_or(0),
                    "error": row.opt_text("error").ok().flatten(), "cursor": row.i64("cursor").unwrap_or(0),
                    "total": row.i64("total").unwrap_or(0), "imported": row.i64("imported").unwrap_or(0),
                    "skipped": row.i64("skipped").unwrap_or(0), "failed": row.i64("failed").unwrap_or(0),
                })).collect::<Vec<_>>() })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/import/messages", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let mailbox_id = req.header_str(&header::HeaderName::from_static("x-mailbox-id")).unwrap_or_default().to_owned();
            let source = req.header_str(&header::HeaderName::from_static("x-import-source")).unwrap_or("mbox").to_ascii_lowercase();
            if !["mbox", "takeout", "eml"].contains(&source.as_str()) {
                return settings_validation_response("source", "must be mbox, takeout, or eml");
            }
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&mailbox_id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            if req.body().is_empty() || req.body().len() > 100 * 1024 * 1024 {
                return settings_validation_response("file", "must be non-empty and no larger than 100 MB");
            }
            let filename = req.header_str(&header::HeaderName::from_static("x-import-filename")).unwrap_or("mail-import").to_owned();
            let raw = req.body();
            let total = match source.as_str() {
                "eml" => 1,
                _ => crate::backup::split_mbox(&String::from_utf8_lossy(raw)).len(),
            };
            let id = match password::generate_opaque_token("imp") { Ok(id) => id, Err(error) => return error.into_response() };
            let key = format!("import-jobs/{id}/source");
            if let Err(error) = s.store.put(&key, Bytes::copy_from_slice(raw), Some("application/octet-stream")).await { return error.into_response(); }
            let now = s.clock.now_unix();
            if let Err(error) = s.db.execute(
                "INSERT INTO import_jobs (id, user_id, mailbox_id, source, status, filename, progress, error, cursor, total, imported, skipped, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'queued', ?, 0, NULL, 0, ?, 0, 0, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str()),
                    wasi_forge::db::SqlValue::from(mailbox_id.as_str()), wasi_forge::db::SqlValue::from(source.as_str()),
                    wasi_forge::db::SqlValue::from(filename.as_str()), wasi_forge::db::SqlValue::from(total as i64),
                    wasi_forge::db::SqlValue::from(now), wasi_forge::db::SqlValue::from(now),
                ],
            ).await { return error.into_response(); }
            if let Err(error) = dispatch_import_job(Arc::clone(&s), id.clone()).await {
                return error.into_response();
            }
            audit_request(&s, &req, Some(&user.id), "import.create", Some(("import_job", &id)), serde_json::json!({ "source": source })).await;
            let mut response = Json(serde_json::json!({ "id": id, "status": "queued", "total": total })).into_response();
            *response.status_mut() = StatusCode::ACCEPTED;
            response
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/import/jobs/:id/resume", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let Some(row) = s.db.query_one("SELECT mailbox_id, source, total FROM import_jobs WHERE id = ? AND user_id = ?", &[wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str())]).await.map_err(|e| e.into_response()).ok().flatten() else { return ForgeError::NotFound("import job not found".to_owned()).into_response(); };
            if row.text("source").ok().as_deref() == Some("imap") && row.i64("total").unwrap_or_default() == 0 {
                return settings_validation_response("job", "IMAP staging was interrupted; start a new import with credentials");
            }
            let mailbox_id = row.text("mailbox_id").unwrap_or_default();
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await { Ok(scope) => scope, Err(error) => return error.into_response() };
            if !scope.contains(&mailbox_id) { return ForgeError::NotFound("import job not found".to_owned()).into_response(); }
            match s.db.execute("UPDATE import_jobs SET status = 'queued', error = NULL, updated_at = ? WHERE id = ? AND user_id = ? AND status IN ('paused', 'cancelled', 'failed')", &[wasi_forge::db::SqlValue::from(s.clock.now_unix()), wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str())]).await {
                Ok(0) => ForgeError::BadRequest("job cannot be resumed".to_owned()).into_response(),
                Ok(_) => match dispatch_import_job(Arc::clone(&s), id.clone()).await {
                    Ok(()) => {
                        audit_request(
                            &s,
                            &req,
                            Some(&user.id),
                            "import.resume",
                            Some(("import_job", &id)),
                            serde_json::json!({}),
                        )
                        .await;
                        Json(serde_json::json!({"resumed":true})).into_response()
                    }
                    Err(error) => error.into_response(),
                },
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/import/jobs/:id/cancel", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            match s.db.execute("UPDATE import_jobs SET status = 'cancelled', updated_at = ? WHERE id = ? AND user_id = ? AND status NOT IN ('completed', 'cancelled')", &[wasi_forge::db::SqlValue::from(s.clock.now_unix()), wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str())]).await {
                Ok(0) => ForgeError::NotFound("import job not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "import.cancel",
                        Some(("import_job", &id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(serde_json::json!({"cancelled":true})).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/import/imap/folders", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: ImapImportInput = match req.json() {
                Ok(input) => input,
                Err(_) => {
                    return settings_validation_response("imap", "invalid connection settings");
                }
            };
            if input.host.trim().is_empty()
                || input.port == 0
                || input.username.trim().is_empty()
                || input.password.is_empty()
                || input.folder.trim().is_empty()
            {
                return settings_validation_response(
                    "imap",
                    "host, port, username, password, and folder are required",
                );
            }
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            if !scope.contains(&input.mailbox_id) {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            }
            #[cfg(all(not(target_arch = "wasm32"), feature = "serve"))]
            {
                match crate::imap::discover_folders(&input).await {
                    Ok(folders) => Json(serde_json::json!({ "folders": folders })).into_response(),
                    Err(error) => error.into_response(),
                }
            }
            #[cfg(not(all(not(target_arch = "wasm32"), feature = "serve")))]
            {
                let _ = input;
                let mut response =
                    Json(serde_json::json!({ "error": "IMAP imports require the native server" }))
                        .into_response();
                *response.status_mut() = StatusCode::NOT_IMPLEMENTED;
                response
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/import/imap", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let input: ImapImportInput = match req.json() { Ok(input) => input, Err(_) => return settings_validation_response("imap", "invalid connection settings") };
            if input.host.trim().is_empty() || input.port == 0 || input.username.trim().is_empty() || input.password.is_empty() || input.folder.trim().is_empty() {
                return settings_validation_response("imap", "host, port, username, password, and folder are required");
            }
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            #[cfg(all(not(target_arch = "wasm32"), feature = "serve"))]
            {
                let session = match crate::imap::connect(&input).await {
                    Ok(session) => session,
                    Err(error) => return error.into_response(),
                };
                let id = match password::generate_opaque_token("imp") {
                    Ok(id) => id,
                    Err(error) => return error.into_response(),
                };
                let now = s.clock.now_unix();
                if let Err(error) = s.db.execute(
                    "INSERT INTO import_jobs (id, user_id, mailbox_id, source, status, filename, progress, error, cursor, total, imported, skipped, created_at, updated_at)
                     VALUES (?, ?, ?, 'imap', 'fetching', ?, 0, NULL, 0, 0, 0, 0, ?, ?)",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                        wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()),
                        wasi_forge::db::SqlValue::from(input.folder.as_str()),
                        wasi_forge::db::SqlValue::from(now),
                        wasi_forge::db::SqlValue::from(now),
                    ],
                ).await {
                    return error.into_response();
                }
                let folder = input.folder;
                let job_id = id.clone();
                let state = Arc::clone(&s);
                tokio::spawn(async move {
                    let staged = crate::imap::stage_import(
                        state.db.as_ref(),
                        state.store.as_ref(),
                        &job_id,
                        &folder,
                        session,
                    ).await;
                    match staged {
                        Ok(_) => {
                            let queued = state.db.query_one(
                                "SELECT status FROM import_jobs WHERE id = ?",
                                &[wasi_forge::db::SqlValue::from(job_id.as_str())],
                            ).await.ok().flatten().and_then(|row| row.text("status").ok());
                            if queued.as_deref() == Some("queued") {
                                let _ = dispatch_import_job(state, job_id).await;
                            }
                        }
                        Err(error) => {
                            let _ = state.db.execute(
                                "UPDATE import_jobs SET status = 'failed', error = ?, updated_at = ? WHERE id = ? AND status != 'cancelled'",
                                &[
                                    wasi_forge::db::SqlValue::from(error.to_string()),
                                    wasi_forge::db::SqlValue::from(state.clock.now_unix()),
                                    wasi_forge::db::SqlValue::from(job_id.as_str()),
                                ],
                            ).await;
                        }
                    }
                });
                audit_request(&s, &req, Some(&user.id), "import.create", Some(("import_job", &id)), serde_json::json!({ "source": "imap" })).await;
                let mut response = Json(serde_json::json!({ "id": id, "status": "fetching" })).into_response();
                *response.status_mut() = StatusCode::ACCEPTED;
                response
            }
            #[cfg(not(all(not(target_arch = "wasm32"), feature = "serve")))]
            {
                let _ = input;
                let mut response = Json(serde_json::json!({ "error": "IMAP imports require the native server" })).into_response();
                *response.status_mut() = StatusCode::NOT_IMPLEMENTED;
                response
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
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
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
            Html(render_search_page(
                &ctx,
                &q,
                &results,
                total,
                s.clock.now_unix(),
            ))
            .into_response()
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
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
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

    // Public appointment booking pages and slot lookup.
    let s = Arc::clone(&state);
    let router = router.get("/book/:user_slug/:event_slug", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user_slug = match req.path_params().require("user_slug") {
                Ok(value) => value.to_owned(),
                Err(error) => return error.into_response(),
            };
            let event_slug = match req.path_params().require("event_slug") {
                Ok(value) => value.to_owned(),
                Err(error) => return error.into_response(),
            };
            let booking =
                match find_public_booking_event(s.db.as_ref(), &user_slug, &event_slug).await {
                    Ok(Some(booking)) => booking,
                    Ok(None) => {
                        return ForgeError::NotFound("booking page not found".to_owned())
                            .into_response();
                    }
                    Err(error) => return error.into_response(),
                };
            if user_slug != booking.user_slug {
                return Redirect::found(format!(
                    "/book/{}/{}",
                    booking.user_slug, booking.event.slug
                ))
                .into_response();
            }
            Html(render_public_booking_page(&booking, &booking.user_slug)).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/book/:user_slug/:event_slug/slots", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Debug, Default, Deserialize)]
            struct SlotsQuery {
                date: Option<String>,
                timezone: Option<String>,
            }
            let user_slug = match req.path_params().require("user_slug") {
                Ok(value) => value.to_owned(),
                Err(error) => return error.into_response(),
            };
            let event_slug = match req.path_params().require("event_slug") {
                Ok(value) => value.to_owned(),
                Err(error) => return error.into_response(),
            };
            let query: SlotsQuery = req.query().unwrap_or_default();
            let Some(date) = query
                .date
                .and_then(|value| NaiveDate::parse_from_str(&value, "%Y-%m-%d").ok())
            else {
                return ForgeError::BadRequest("date must use YYYY-MM-DD".to_owned())
                    .into_response();
            };
            let Some(timezone) = query.timezone.and_then(|value| value.parse::<Tz>().ok()) else {
                return ForgeError::BadRequest("timezone must be a valid IANA timezone".to_owned())
                    .into_response();
            };
            let booking =
                match find_public_booking_event(s.db.as_ref(), &user_slug, &event_slug).await {
                    Ok(Some(booking)) => booking,
                    Ok(None) => {
                        return ForgeError::NotFound("booking page not found".to_owned())
                            .into_response();
                    }
                    Err(error) => return error.into_response(),
                };
            let host_timezone =
                match booking_host_timezone(s.db.as_ref(), &booking.event.user_id).await {
                    Ok(timezone) => timezone,
                    Err(error) => return error.into_response(),
                };
            let Some((day_start, day_end)) = local_day_bounds(date, timezone) else {
                return Json(serde_json::json!({"slots":[]})).into_response();
            };
            let before = i64::from(booking.event.buffer_minutes) * 60;
            let after =
                i64::from(booking.event.duration_minutes + booking.event.buffer_minutes) * 60;
            let busy = match load_busy_times(
                s.db.as_ref(),
                &booking.event.user_id,
                day_start.saturating_sub(before),
                day_end.saturating_add(after),
            )
            .await
            {
                Ok(times) => times,
                Err(error) => return error.into_response(),
            };
            let now = s.clock.now_unix();
            let slots = compute_slots(
                &booking.event.availability,
                date,
                host_timezone,
                timezone,
                booking.event.duration_minutes,
                booking.event.buffer_minutes,
                &busy,
            )
            .into_iter()
            .filter(|slot| slot.starts_at > now)
            .collect::<Vec<_>>();
            Json(serde_json::json!({"slots":slots})).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/api/book/:user_slug/:event_slug", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user_slug = match req.path_params().require("user_slug") {
                Ok(value) => value.to_owned(),
                Err(error) => return error.into_response(),
            };
            let event_slug = match req.path_params().require("event_slug") {
                Ok(value) => value.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: BookingSubmission = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let email = input.email.trim().to_ascii_lowercase();
            if input.name.trim().is_empty()
                || input.name.trim().len() > 120
                || !wasi_forge::validation::is_valid_email(&email)
            {
                return ForgeError::BadRequest("enter a name and valid email address".to_owned())
                    .into_response();
            }
            let visitor_ip = request_ip(&req).unwrap_or("unknown");
            let rate_key = format!("booking:{user_slug}:{visitor_ip}:{email}");
            if let Err(error) = enforce_rate_limit(
                s.rate_limiter.as_ref(),
                &rate_key,
                5,
                3_600,
                s.clock.now_unix(),
            )
            .await
            {
                return error.into_response();
            }
            if !input.website.trim().is_empty() {
                return Json(serde_json::json!({"confirmed":true})).into_response();
            }
            let booking =
                match find_public_booking_event(s.db.as_ref(), &user_slug, &event_slug).await {
                    Ok(Some(booking)) => booking,
                    Ok(None) => {
                        return ForgeError::NotFound("booking page not found".to_owned())
                            .into_response();
                    }
                    Err(error) => return error.into_response(),
                };
            let host_timezone =
                match booking_host_timezone(s.db.as_ref(), &booking.event.user_id).await {
                    Ok(timezone) => timezone,
                    Err(error) => return error.into_response(),
                };
            let Ok(timezone) = input.timezone.parse::<Tz>() else {
                return ForgeError::BadRequest("timezone must be a valid IANA timezone".to_owned())
                    .into_response();
            };
            let Some(instant) = chrono::DateTime::<Utc>::from_timestamp(input.starts_at, 0) else {
                return ForgeError::BadRequest("invalid appointment time".to_owned())
                    .into_response();
            };
            let date = instant.with_timezone(&timezone).date_naive();
            let Some((day_start, day_end)) = local_day_bounds(date, timezone) else {
                return ForgeError::BadRequest("invalid appointment date".to_owned())
                    .into_response();
            };
            let before = i64::from(booking.event.buffer_minutes) * 60;
            let after =
                i64::from(booking.event.duration_minutes + booking.event.buffer_minutes) * 60;
            let busy = match load_busy_times(
                s.db.as_ref(),
                &booking.event.user_id,
                day_start.saturating_sub(before),
                day_end.saturating_add(after),
            )
            .await
            {
                Ok(times) => times,
                Err(error) => return error.into_response(),
            };
            let slots = compute_slots(
                &booking.event.availability,
                date,
                host_timezone,
                timezone,
                booking.event.duration_minutes,
                booking.event.buffer_minutes,
                &busy,
            );
            let now = s.clock.now_unix();
            let Some(slot) = slots
                .into_iter()
                .find(|slot| slot.starts_at == input.starts_at && slot.starts_at > now)
            else {
                return ForgeError::BadRequest(
                    "that appointment time is no longer available".to_owned(),
                )
                .into_response();
            };
            let event_input = CalendarEventInput {
                title: format!("{} with {}", booking.event.title, input.name.trim()),
                description: Some(format!("Booked by {}", email)),
                location: None,
                starts_at: slot.starts_at,
                ends_at: slot.ends_at,
                all_day: false,
                reminder_minutes: None,
            };
            let calendar_event = match create_calendar_event(
                s.db.as_ref(),
                &booking.event.user_id,
                &event_input,
                s.clock.now_unix(),
            )
            .await
            {
                Ok(event) => event,
                Err(error) => return error.into_response(),
            };
            let mut icalendar = render_icalendar(std::slice::from_ref(&calendar_event));
            icalendar = icalendar.replace(
                "CALSCALE:GREGORIAN\r\n",
                "CALSCALE:GREGORIAN\r\nMETHOD:REQUEST\r\n",
            );
            let subject = format!("Confirmed: {}", booking.event.title);
            let sender_domain = booking
                .host_email
                .rsplit_once('@')
                .map(|(_, domain)| domain)
                .unwrap_or_default();
            for recipient in [&email, &booking.host_email] {
                let message = match booking_confirmation_email(
                    &booking.host_email,
                    recipient,
                    &subject,
                    &icalendar,
                ) {
                    Ok(message) => message,
                    Err(error) => return error.into_response(),
                };
                if let Err(error) = s
                    .transport_resolver
                    .send_for_domain(sender_domain, message)
                    .await
                {
                    tracing::warn!(%error, "booking confirmation email failed");
                    return ForgeError::Internal("could not send booking confirmation".to_owned())
                        .into_response();
                }
            }
            Json(serde_json::json!({"confirmed":true,"starts_at":slot.starts_at})).into_response()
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
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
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
            let booking_slug =
                match crate::booking::ensure_booking_slug(s.db.as_ref(), &user.id).await {
                    Ok(slug) => slug,
                    Err(error) => return error.into_response(),
                };
            Html(render_calendar_page(&ctx, &events, &booking_slug)).into_response()
        }
    })?;

    // GET /drive (SSR drive view)
    let s = Arc::clone(&state);
    let router = router.get("/drive", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct DriveQuery {
                folder_id: Option<String>,
            }
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/login").into_response();
            };
            let query: DriveQuery = req.query().unwrap_or_default();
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
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let files = list_drive_files_in_folder(s.db.as_ref(), &user.id, query.folder_id.as_deref())
                .await
                .unwrap_or_default();
            let drive_folders = match list_drive_folders(s.db.as_ref(), &user.id, query.folder_id.as_deref()).await {
                Ok(folders) => folders,
                Err(error) => return error.into_response(),
            };
            let breadcrumbs = match query.folder_id.as_deref() {
                Some(folder_id) => match drive_breadcrumbs(s.db.as_ref(), &user.id, folder_id).await {
                    Ok(path) => path,
                    Err(error) => return error.into_response(),
                },
                None => Vec::new(),
            };
            let storage_used = s.db.query_one(
                "SELECT COALESCE(SUM(size_bytes), 0) AS bytes FROM drive_files WHERE user_id = ?",
                &[wasi_forge::db::SqlValue::from(user.id.as_str())],
            ).await.ok().flatten().and_then(|row| row.opt_i64("bytes").ok().flatten()).unwrap_or(0).max(0) as u64;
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
            Html(render_drive_page(
                &ctx,
                &files,
                &drive_folders,
                &breadcrumbs,
                query.folder_id.as_deref(),
                storage_used,
            ))
            .into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/api-keys", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            match s.db.query(
                "SELECT id, name, key_prefix, scopes_json, created_at, last_used_at, expires_at, revoked_at FROM admin_api_keys ORDER BY created_at DESC",
                &[],
            ).await {
                Ok(rows) => Json(serde_json::json!({ "keys": rows.into_iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "name": row.text("name").unwrap_or_default(),
                    "key_prefix": row.text("key_prefix").unwrap_or_default(),
                    "scopes": serde_json::from_str::<Vec<String>>(&row.text("scopes_json").unwrap_or_default()).unwrap_or_default(),
                    "created_at": row.i64("created_at").unwrap_or(0),
                    "last_used_at": row.opt_i64("last_used_at").ok().flatten(),
                    "expires_at": row.opt_i64("expires_at").ok().flatten(),
                    "revoked_at": row.opt_i64("revoked_at").ok().flatten(),
                })).collect::<Vec<_>>() })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/api-keys", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let input: serde_json::Value = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let name = input["name"].as_str().unwrap_or_default().trim();
            let mut scopes = input["scopes"].as_array().cloned().unwrap_or_default()
                .into_iter().filter_map(|scope| scope.as_str().map(str::to_owned)).collect::<Vec<_>>();
            scopes.sort();
            scopes.dedup();
            let allowed = ["accounts", "domains", "mailboxes", "messages", "send", "storage", "jmap"];
            if name.is_empty() || scopes.is_empty()
                || scopes.iter().any(|scope| !allowed.contains(&scope.as_str()))
            {
                return settings_validation_response("api_key", "requires a name and supported scopes");
            }
            let id = match password::generate_opaque_token("akid") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let token = match password::generate_opaque_token("ak") {
                Ok(token) => token,
                Err(error) => return error.into_response(),
            };
            let key_hash = password::hash_token_sha256(&token);
            let key_prefix = token.chars().take(14).collect::<String>();
            let scopes_json = serde_json::to_string(&scopes).unwrap_or_else(|_| "[]".to_owned());
            let expires_at = input["expires_at"].as_i64().or_else(|| {
                input["expires_in_days"].as_u64()
                    .filter(|days| *days > 0 && *days <= 3650)
                    .map(|days| s.clock.now_unix().saturating_add(i64::try_from(days).unwrap_or(0).saturating_mul(86_400)))
            });
            let now = s.clock.now_unix();
            match s.db.execute(
                "INSERT INTO admin_api_keys (id, name, key_hash, key_prefix, scopes_json, created_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(name),
                    wasi_forge::db::SqlValue::from(key_hash.as_str()), wasi_forge::db::SqlValue::from(key_prefix.as_str()),
                    wasi_forge::db::SqlValue::from(scopes_json.as_str()), wasi_forge::db::SqlValue::from(now),
                    wasi_forge::db::SqlValue::from(expires_at),
                ],
            ).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&actor.id), "admin.api_key.create", Some(("admin_api_key", &id)), serde_json::json!({ "scopes": scopes })).await;
                    let mut response = Json(serde_json::json!({ "id": id, "token": token, "key_prefix": key_prefix })).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/api-keys/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .execute(
                    "UPDATE admin_api_keys SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
                    &[
                        wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                        wasi_forge::db::SqlValue::from(id.as_str()),
                    ],
                )
                .await
            {
                Ok(0) => ForgeError::NotFound("admin API key not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "admin.api_key.revoke",
                        Some(("admin_api_key", &id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(serde_json::json!({ "revoked": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/webhooks", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            match s.db.query(
                "SELECT id, name, target_url, events_json, enabled, created_at FROM webhooks ORDER BY created_at DESC",
                &[],
            ).await {
                Ok(rows) => Json(serde_json::json!({ "webhooks": rows.into_iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(),
                    "name": row.text("name").unwrap_or_default(),
                    "target_url": row.text("target_url").unwrap_or_default(),
                    "events": serde_json::from_str::<Vec<String>>(&row.text("events_json").unwrap_or_default()).unwrap_or_default(),
                    "enabled": row.bool("enabled").unwrap_or(false),
                    "created_at": row.i64("created_at").unwrap_or(0),
                })).collect::<Vec<_>>() })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/webhooks", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let input: serde_json::Value = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let name = input["name"].as_str().unwrap_or_default().trim();
            let endpoint = input["target_url"].as_str().unwrap_or_default().trim();
            let events = input["events"].as_array().cloned().unwrap_or_default()
                .into_iter().filter_map(|event| event.as_str().map(str::to_owned)).collect::<Vec<_>>();
            let allowed = ["message.received", "message.sent", "message.bounced", "mailbox.created", "account.created"];
            if name.is_empty() || !crate::webhooks::valid_endpoint(endpoint)
                || events.is_empty() || events.iter().any(|event| !allowed.contains(&event.as_str()))
            {
                return settings_validation_response("webhook", "requires a name, HTTPS/localhost URL, and supported events");
            }
            let id = match password::generate_opaque_token("whk") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let secret = match password::generate_opaque_token("wsec") {
                Ok(secret) => secret,
                Err(error) => return error.into_response(),
            };
            let encrypted = match crate::secret_box::encrypt(&s.secret_key, &secret) {
                Ok(value) => value,
                Err(error) => return error.into_response(),
            };
            let events_json = serde_json::to_string(&events).unwrap_or_else(|_| "[]".to_owned());
            let now = s.clock.now_unix();
            match s.db.execute(
                "INSERT INTO webhooks (id, name, target_url, secret_box, events_json, enabled, retry_limit, created_at, updated_at) VALUES (?, ?, ?, ?, ?, TRUE, 6, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(name),
                    wasi_forge::db::SqlValue::from(endpoint), wasi_forge::db::SqlValue::from(encrypted.as_str()),
                    wasi_forge::db::SqlValue::from(events_json.as_str()), wasi_forge::db::SqlValue::from(now),
                    wasi_forge::db::SqlValue::from(now),
                ],
            ).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&actor.id), "admin.webhook.create", Some(("webhook", &id)), serde_json::json!({})).await;
                    let mut response = Json(serde_json::json!({ "id": id, "secret": secret })).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/webhooks/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let input: serde_json::Value = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let name = input["name"].as_str().unwrap_or_default().trim();
            let endpoint = input["target_url"].as_str().unwrap_or_default().trim();
            let events = input["events"].as_array().cloned().unwrap_or_default()
                .into_iter().filter_map(|event| event.as_str().map(str::to_owned)).collect::<Vec<_>>();
            let enabled = input["enabled"].as_bool().unwrap_or(true);
            let allowed = ["message.received", "message.sent", "message.bounced", "mailbox.created", "account.created"];
            if name.is_empty() || !crate::webhooks::valid_endpoint(endpoint)
                || events.is_empty() || events.iter().any(|event| !allowed.contains(&event.as_str()))
            {
                return settings_validation_response("webhook", "requires a name, HTTPS/localhost URL, and supported events");
            }
            let events_json = serde_json::to_string(&events).unwrap_or_else(|_| "[]".to_owned());
            match s.db.execute(
                "UPDATE webhooks SET name = ?, target_url = ?, events_json = ?, enabled = ?, updated_at = ? WHERE id = ?",
                &[
                    wasi_forge::db::SqlValue::from(name), wasi_forge::db::SqlValue::from(endpoint),
                    wasi_forge::db::SqlValue::from(events_json.as_str()), wasi_forge::db::SqlValue::from(enabled),
                    wasi_forge::db::SqlValue::from(s.clock.now_unix()), wasi_forge::db::SqlValue::from(id.as_str()),
                ],
            ).await {
                Ok(0) => ForgeError::NotFound("webhook not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(&s, &req, Some(&actor.id), "admin.webhook.update", Some(("webhook", &id)), serde_json::json!({ "enabled": enabled })).await;
                    Json(serde_json::json!({ "updated": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/webhooks/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s
                .db
                .execute(
                    "DELETE FROM webhooks WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(0) => ForgeError::NotFound("webhook not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "admin.webhook.delete",
                        Some(("webhook", &id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(serde_json::json!({ "deleted": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/api/admin/webhooks/:id/deliveries", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s.db.query(
                "SELECT id, event_type, payload_json, status, attempts, next_attempt_at, response_code, response_body, created_at, delivered_at FROM webhook_deliveries WHERE webhook_id = ? ORDER BY created_at DESC LIMIT 100",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(rows) => Json(serde_json::json!({ "deliveries": rows.into_iter().map(|row| serde_json::json!({
                    "id": row.text("id").unwrap_or_default(), "event": row.text("event_type").unwrap_or_default(),
                    "payload": row.text("payload_json").unwrap_or_default(), "status": row.text("status").unwrap_or_default(),
                    "attempts": row.i64("attempts").unwrap_or(0), "next_attempt_at": row.opt_i64("next_attempt_at").ok().flatten(),
                    "response_code": row.opt_i64("response_code").ok().flatten(), "response_body": row.opt_text("response_body").ok().flatten(),
                    "created_at": row.i64("created_at").unwrap_or(0), "delivered_at": row.opt_i64("delivered_at").ok().flatten(),
                })).collect::<Vec<_>>() })).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/webhooks/:id/test", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let webhook_id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let delivery_id = match password::generate_opaque_token("whd") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let now = s.clock.now_unix();
            let payload = serde_json::json!({ "event": "ping", "created_at": now });
            let payload = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_owned());
            match s.db.execute(
                "INSERT INTO webhook_deliveries (id, webhook_id, event_type, payload_json, status, attempts, next_attempt_at, created_at) VALUES (?, ?, 'ping', ?, 'pending', 0, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(delivery_id.as_str()), wasi_forge::db::SqlValue::from(webhook_id.as_str()),
                    wasi_forge::db::SqlValue::from(payload.as_str()), wasi_forge::db::SqlValue::from(now), wasi_forge::db::SqlValue::from(now),
                ],
            ).await {
                Ok(_) => match crate::webhooks::runtime_http_client() {
                    Ok(http) => match crate::webhooks::dispatch_delivery(s.db.as_ref(), http.as_ref(), &s.secret_key, &delivery_id, now).await {
                        Ok(()) => {
                            audit_request(&s, &req, Some(&actor.id), "admin.webhook.test", Some(("webhook", &webhook_id)), serde_json::json!({})).await;
                            Json(serde_json::json!({ "delivery_id": delivery_id })).into_response()
                        }
                        Err(error) => error.into_response(),
                    },
                    Err(error) => error.into_response(),
                },
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/webhooks/deliveries/:id/retry", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let now = s.clock.now_unix();
            match s.db.execute(
                "UPDATE webhook_deliveries SET status = 'pending', next_attempt_at = ?, attempts = 0 WHERE id = ? AND status != 'delivered'",
                &[wasi_forge::db::SqlValue::from(now), wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(0) => return ForgeError::NotFound("retryable webhook delivery not found".to_owned()).into_response(),
                Ok(_) => {}
                Err(error) => return error.into_response(),
            }
            match crate::webhooks::runtime_http_client() {
                Ok(http) => match crate::webhooks::dispatch_delivery(s.db.as_ref(), http.as_ref(), &s.secret_key, &id, now).await {
                    Ok(()) => {
                        audit_request(&s, &req, Some(&actor.id), "admin.webhook.retry", Some(("webhook_delivery", &id)), serde_json::json!({})).await;
                        Json(serde_json::json!({ "retried": true })).into_response()
                    }
                    Err(error) => error.into_response(),
                },
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/spam-filter", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let settings = match crate::spam::load_settings(s.db.as_ref()).await {
                Ok(settings) => settings,
                Err(error) => return error.into_response(),
            };
            let rules = match s.db.query(
                "SELECT id, field, pattern, enabled FROM spam_rules WHERE field IN ('allow_sender', 'block_sender') ORDER BY priority DESC, created_at ASC",
                &[],
            ).await {
                Ok(rules) => rules,
                Err(error) => return error.into_response(),
            };
            let training = match s.db.query(
                "SELECT label, COUNT(*) AS count FROM spam_training GROUP BY label",
                &[],
            ).await {
                Ok(training) => training,
                Err(error) => return error.into_response(),
            };
            let lists = rules.iter().map(|row| serde_json::json!({
                "id": row.text("id").unwrap_or_default(),
                "kind": row.text("field").unwrap_or_default(),
                "pattern": row.text("pattern").unwrap_or_default(),
                "enabled": row.bool("enabled").unwrap_or(false),
            })).collect::<Vec<_>>();
            let stats = training.iter().map(|row| serde_json::json!({
                "label": row.text("label").unwrap_or_default(),
                "count": row.i64("count").unwrap_or(0),
            })).collect::<Vec<_>>();
            audit_request(
                &s,
                &req,
                Some(&actor.id),
                "admin.spam.view",
                None,
                serde_json::json!({}),
            ).await;
            Json(serde_json::json!({ "settings": settings, "lists": lists, "training": stats })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/spam-filter", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let settings: crate::spam::SpamSettings = match req.json() {
                Ok(settings) => settings,
                Err(error) => return error.into_response(),
            };
            if !settings.threshold.is_finite()
                || !(0.0..=100.0).contains(&settings.threshold)
                || settings.reject_threshold.is_some_and(|threshold| {
                    !threshold.is_finite() || threshold <= settings.threshold || threshold > 1000.0
                })
            {
                return settings_validation_response("threshold", "is outside the supported range");
            }
            match crate::spam::save_settings(s.db.as_ref(), &settings, s.clock.now_unix()).await {
                Ok(()) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "admin.spam.settings.update",
                        None,
                        serde_json::json!({ "threshold": settings.threshold }),
                    )
                    .await;
                    Json(serde_json::json!({ "settings": settings })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/spam-filter/lists", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let input: serde_json::Value = match req.json() {
                Ok(input) => input,
                Err(error) => return error.into_response(),
            };
            let kind = input["kind"].as_str().unwrap_or_default();
            let pattern = input["pattern"].as_str().unwrap_or_default().trim().to_ascii_lowercase();
            if !matches!(kind, "allow_sender" | "block_sender")
                || !wasi_forge::validation::is_valid_email(&pattern)
            {
                return settings_validation_response("pattern", "must be a valid sender email address");
            }
            let id = match password::generate_opaque_token("spr") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            match s.db.execute(
                "INSERT INTO spam_rules (id, field, pattern, action, priority, enabled, created_at) VALUES (?, ?, ?, 'mark', 100, TRUE, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(kind),
                    wasi_forge::db::SqlValue::from(pattern.as_str()),
                    wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                ],
            ).await {
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "admin.spam.list.create",
                        Some(("spam_rule", &id)),
                        serde_json::json!({ "kind": kind }),
                    ).await;
                    let mut response = Json(serde_json::json!({ "id": id, "kind": kind, "pattern": pattern })).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/admin/spam-filter/lists/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            match s.db.execute(
                "DELETE FROM spam_rules WHERE id = ? AND field IN ('allow_sender', 'block_sender')",
                &[wasi_forge::db::SqlValue::from(id.as_str())],
            ).await {
                Ok(0) => ForgeError::NotFound("spam list entry not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "admin.spam.list.delete",
                        Some(("spam_rule", &id)),
                        serde_json::json!({}),
                    ).await;
                    Json(serde_json::json!({ "deleted": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/admin/spam-filter/reset", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(actor) => actor,
                Err(error) => return error.into_response(),
            };
            match s.db.execute("DELETE FROM spam_training", &[]).await {
                Ok(deleted) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&actor.id),
                        "admin.spam.training.reset",
                        None,
                        serde_json::json!({ "deleted": deleted }),
                    )
                    .await;
                    Json(serde_json::json!({ "deleted": deleted })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/general", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            if user.role != UserRole::Admin {
                return ForgeError::Forbidden("admin role required".to_owned()).into_response();
            }
            match load_general(s.db.as_ref()).await {
                Ok(settings) => Json(settings).into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/admin/general", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            if user.role != UserRole::Admin {
                return ForgeError::Forbidden("admin role required".to_owned()).into_response();
            }
            let input: GeneralSettings = match req.json() {
                Ok(input) => input,
                Err(_) => {
                    return settings_validation_response("settings", "invalid general settings");
                }
            };
            match save_general(s.db.as_ref(), input, s.clock.now_unix()).await {
                Ok(settings) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "admin.general.update",
                        Some(("setting", "general")),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(settings).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;

    let mut router = router;
    let s = Arc::clone(&state);
    router = router.get("/mailboxes/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let actor = match authenticate_admin(&s, &req).await {
                Ok(user) => user,
                Err(ForgeError::Forbidden(_)) => {
                    return ForgeError::Forbidden("admin access required".to_owned())
                        .into_response();
                }
                Err(_) => return Redirect::found("/login").into_response(),
            };
            let id = match req.path_params().require("id") {
                Ok(id) => id.to_owned(),
                Err(error) => return error.into_response(),
            };
            let Some(row) = (match s
                .db
                .query_one(
                    "SELECT id, address, display_name, catch_all FROM mailboxes WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(row) => row,
                Err(error) => return error.into_response(),
            }) else {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            };
            let users = match list_users(s.db.as_ref(), &actor).await {
                Ok(users) => users,
                Err(error) => return error.into_response(),
            };
            let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &actor.id)
                .await
                .unwrap_or_default();
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &actor.id, MailboxPermission::ReadOnly)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            let folders = list_folders(s.db.as_ref(), &scope)
                .await
                .unwrap_or_default();
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let ctx = ShellContext {
                user: &actor,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: None,
                active_nav: "admin:mailboxes",
                branding: branding.as_ref(),
                shortcuts_enabled: get_prefs(s.db.as_ref(), &actor.id)
                    .await
                    .map(|prefs| prefs.shortcuts_enabled)
                    .unwrap_or(true),
            };
            Html(render_admin_mailbox_detail_page(
                &ctx,
                &id,
                &row.text("address").unwrap_or_default(),
                &row.text("display_name").unwrap_or_default(),
                row.bool("catch_all").unwrap_or(false),
                &users,
            ))
            .into_response()
        }
    })?;
    for &(path, subsection) in &[
        ("/accounts/:id", "profile"),
        ("/accounts/:id/mailboxes", "mailboxes"),
        ("/accounts/:id/password", "password"),
        ("/accounts/:id/permissions", "permissions"),
    ] {
        let s = Arc::clone(&state);
        router = router.get(path, move |req| {
            let s = Arc::clone(&s);
            async move {
                let actor = match authenticate_admin(&s, &req).await {
                    Ok(user) => user,
                    Err(_) => return Redirect::found("/login").into_response(),
                };
                let id = match req.path_params().require("id") {
                    Ok(id) => id.to_owned(),
                    Err(error) => return error.into_response(),
                };
                let Some(row) = (match s
                    .db
                    .query_one(
                        "SELECT id, email, display_name, role, disabled, is_primary, deleted_at
                     FROM users WHERE id = ?",
                        &[wasi_forge::db::SqlValue::from(id.as_str())],
                    )
                    .await
                {
                    Ok(row) => row,
                    Err(error) => return error.into_response(),
                }) else {
                    return ForgeError::NotFound("account not found".to_owned()).into_response();
                };
                let target = User {
                    id: row.text("id").unwrap_or_default(),
                    email: row.text("email").unwrap_or_default(),
                    display_name: row.text("display_name").unwrap_or_default(),
                    role: UserRole::parse(&row.text("role").unwrap_or_default()),
                    disabled: row.bool("disabled").unwrap_or(false),
                    is_primary: row.bool("is_primary").unwrap_or(false),
                };
                let is_primary = row.bool("is_primary").unwrap_or(false);
                let is_deleted = row.opt_i64("deleted_at").unwrap_or(None).is_some();
                let current_is_primary =
                    s.db.query_one(
                        "SELECT is_primary FROM users WHERE id = ?",
                        &[wasi_forge::db::SqlValue::from(actor.id.as_str())],
                    )
                    .await
                    .ok()
                    .flatten()
                    .is_some_and(|primary| primary.bool("is_primary").unwrap_or(false));
                let mailboxes = match list_accessible_mailboxes(s.db.as_ref(), &actor.id).await {
                    Ok(mailboxes) => mailboxes,
                    Err(error) => return error.into_response(),
                };
                let scope = match resolve_mailbox_scope(
                    s.db.as_ref(),
                    &actor.id,
                    MailboxPermission::ReadOnly,
                )
                .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
                let folders = list_folders(s.db.as_ref(), &scope)
                    .await
                    .unwrap_or_default();
                let branding = get_workspace_branding(s.db.as_ref()).await.ok();
                let ctx = ShellContext {
                    user: &actor,
                    mailboxes: &mailboxes,
                    folders: &folders,
                    active_mailbox_id: None,
                    active_nav: "admin:accounts",
                    branding: branding.as_ref(),
                    shortcuts_enabled: get_prefs(s.db.as_ref(), &actor.id)
                        .await
                        .map(|prefs| prefs.shortcuts_enabled)
                        .unwrap_or(true),
                };
                Html(crate::views::render_account_detail_page(
                    &ctx,
                    &target,
                    subsection,
                    is_primary,
                    is_deleted,
                    current_is_primary,
                ))
                .into_response()
            }
        })?;
    }

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/activity", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct ActivityQuery {
                kind: Option<String>,
                from: Option<String>,
                to: Option<String>,
                page: Option<usize>,
                limit: Option<usize>,
            }
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let query = req.query::<ActivityQuery>().unwrap_or_default();
            let from = parse_date_bound(query.from.as_deref(), false);
            let to = parse_date_bound(query.to.as_deref(), true);
            let page = query.page.unwrap_or(1).max(1);
            let limit = query.limit.unwrap_or(50).clamp(1, 100);
            let offset = page.saturating_sub(1).saturating_mul(limit);
            let include = |kind: &str| {
                query
                    .kind
                    .as_deref()
                    .is_none_or(|selected| selected.is_empty() || selected == kind)
            };
            let mut items = Vec::new();
            if include("audit") {
                let (range, params) = date_range_clause("l.created_at", from, to);
                let sql = format!(
                    "SELECT l.action, l.target_type, l.target_id, l.ip, l.created_at, u.email AS actor
                     FROM audit_logs l LEFT JOIN users u ON u.id = l.actor_user_id
                     WHERE {range} ORDER BY l.created_at DESC LIMIT 500"
                );
                let rows = match s.db.query(&sql, &params).await {
                    Ok(rows) => rows,
                    Err(error) => return error.into_response(),
                };
                items.extend(rows.into_iter().map(|row| {
                    let action = row.text("action").unwrap_or_default();
                    let target_type = row.opt_text("target_type").ok().flatten();
                    let target_id = row.opt_text("target_id").ok().flatten();
                    serde_json::json!({
                        "timestamp": row.i64("created_at").unwrap_or(0),
                        "kind": "audit",
                        "summary": action,
                        "detail": match (target_type, target_id) {
                            (Some(kind), Some(id)) => format!("{kind}: {id}"),
                            _ => "Security and administration event".to_owned(),
                        },
                        "actor": row.opt_text("actor").ok().flatten(),
                        "ip": row.opt_text("ip").ok().flatten(),
                    })
                }));
            }
            if include("inbound") {
                let (range, params) = date_range_clause("created_at", from, to);
                let sql = format!(
                    "SELECT idempotency_key, status, attempts, last_error, created_at
                     FROM inbound_events WHERE {range} ORDER BY created_at DESC LIMIT 500"
                );
                let rows = match s.db.query(&sql, &params).await {
                    Ok(rows) => rows,
                    Err(error) => return error.into_response(),
                };
                items.extend(rows.into_iter().map(|row| serde_json::json!({
                    "timestamp": row.i64("created_at").unwrap_or(0),
                    "kind": "inbound",
                    "summary": format!("Inbound {}", row.text("idempotency_key").unwrap_or_default()),
                    "detail": row.opt_text("last_error").ok().flatten().unwrap_or_else(|| row.text("status").unwrap_or_default()),
                    "actor": serde_json::Value::Null,
                    "ip": serde_json::Value::Null,
                })));
            }
            if include("webhook") {
                let (range, params) = date_range_clause("created_at", from, to);
                let sql = format!(
                    "SELECT event_type, status, attempts, response_code, created_at
                     FROM webhook_deliveries WHERE {range} ORDER BY created_at DESC LIMIT 500"
                );
                let rows = match s.db.query(&sql, &params).await {
                    Ok(rows) => rows,
                    Err(error) => return error.into_response(),
                };
                items.extend(rows.into_iter().map(|row| serde_json::json!({
                    "timestamp": row.i64("created_at").unwrap_or(0),
                    "kind": "webhook",
                    "summary": row.text("event_type").unwrap_or_default(),
                    "detail": format!("{} · attempt {}", row.text("status").unwrap_or_default(), row.i64("attempts").unwrap_or(0)),
                    "actor": serde_json::Value::Null,
                    "ip": serde_json::Value::Null,
                })));
            }
            if include("send") {
                let (range, params) = date_range_clause("m.received_at", from, to);
                let sql = format!(
                    "SELECT m.id, m.subject, m.sender_address, m.mailbox_id, m.received_at AS created_at
                     FROM messages m JOIN folders f ON f.id = m.folder_id
                     WHERE f.slug = 'sent' AND {range} ORDER BY m.received_at DESC LIMIT 500"
                );
                let rows = match s.db.query(&sql, &params).await {
                    Ok(rows) => rows,
                    Err(error) => return error.into_response(),
                };
                items.extend(rows.into_iter().map(|row| serde_json::json!({
                    "timestamp": row.i64("created_at").unwrap_or(0),
                    "kind": "send",
                    "summary": format!("Sent: {}", row.text("subject").unwrap_or_default()),
                    "detail": format!("{} · {}", row.text("sender_address").unwrap_or_default(), row.text("mailbox_id").unwrap_or_default()),
                    "actor": serde_json::Value::Null,
                    "ip": serde_json::Value::Null,
                })));
            }
            items.sort_by_key(|item| std::cmp::Reverse(item["timestamp"].as_i64().unwrap_or(0)));
            let has_more = items.len() > offset.saturating_add(limit);
            let items = items.into_iter().skip(offset).take(limit).collect::<Vec<_>>();
            Json(serde_json::json!({ "items": items, "page": page, "limit": limit, "has_more": has_more })).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/audit-logs", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Default, Deserialize)]
            struct AuditQuery {
                action: Option<String>,
                from: Option<String>,
                to: Option<String>,
                page: Option<usize>,
                limit: Option<usize>,
            }
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let query = req.query::<AuditQuery>().unwrap_or_default();
            let action = query.action.map(|value| format!("%{value}%"));
            let from = parse_date_bound(query.from.as_deref(), false);
            let to = parse_date_bound(query.to.as_deref(), true);
            let page = query.page.unwrap_or(1).max(1);
            let limit = query.limit.unwrap_or(50).clamp(1, 100);
            let offset = page.saturating_sub(1).saturating_mul(limit);
            let (range, mut params) = date_range_clause("l.created_at", from, to);
            let mut clauses = vec![range];
            if let Some(action) = action.as_deref() {
                clauses.push("l.action LIKE ?".to_owned());
                params.push(wasi_forge::db::SqlValue::from(action));
            }
            let sql = format!(
                "SELECT l.id, l.actor_user_id, u.email AS actor, l.action, l.target_type, l.target_id, l.ip, l.created_at
                 FROM audit_logs l LEFT JOIN users u ON u.id = l.actor_user_id
                 WHERE {} ORDER BY l.created_at DESC LIMIT ? OFFSET ?",
                clauses.join(" AND ")
            );
            params.push(wasi_forge::db::SqlValue::from(
                i64::try_from(limit.saturating_add(1)).unwrap_or(101),
            ));
            params.push(wasi_forge::db::SqlValue::from(
                i64::try_from(offset).unwrap_or(i64::MAX),
            ));
            let rows = match s.db.query(&sql, &params).await {
                Ok(rows) => rows,
                Err(error) => return error.into_response(),
            };
            let has_more = rows.len() > limit;
            let items = rows.into_iter().take(limit).map(|row| serde_json::json!({
                "id": row.text("id").unwrap_or_default(),
                "actor": row.opt_text("actor").ok().flatten(),
                "action": row.text("action").unwrap_or_default(),
                "target_type": row.opt_text("target_type").ok().flatten(),
                "target_id": row.opt_text("target_id").ok().flatten(),
                "ip": row.opt_text("ip").ok().flatten(),
                "created_at": row.i64("created_at").unwrap_or(0),
            })).collect::<Vec<_>>();
            Json(serde_json::json!({ "items": items, "page": page, "has_more": has_more })).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/ai-usage", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            let totals = match s.db.query_one(
                "SELECT COUNT(*) AS requests, COALESCE(SUM(input_tokens), 0) AS input_tokens,
                        COALESCE(SUM(output_tokens), 0) AS output_tokens, COALESCE(SUM(cost_micros), 0) AS cost_micros
                 FROM ai_usage",
                &[],
            ).await {
                Ok(Some(row)) => serde_json::json!({
                    "requests": row.i64("requests").unwrap_or(0),
                    "input_tokens": row.i64("input_tokens").unwrap_or(0),
                    "output_tokens": row.i64("output_tokens").unwrap_or(0),
                    "cost_micros": row.i64("cost_micros").unwrap_or(0),
                }),
                Ok(None) => serde_json::json!({ "requests": 0, "input_tokens": 0, "output_tokens": 0, "cost_micros": 0 }),
                Err(error) => return error.into_response(),
            };
            let groups = match s.db.query(
                "SELECT u.email AS user, a.model, COUNT(*) AS requests,
                        COALESCE(SUM(a.input_tokens), 0) AS input_tokens,
                        COALESCE(SUM(a.output_tokens), 0) AS output_tokens,
                        COALESCE(SUM(a.cost_micros), 0) AS cost_micros
                 FROM ai_usage a LEFT JOIN users u ON u.id = a.user_id
                 GROUP BY a.user_id, u.email, a.model ORDER BY requests DESC LIMIT 200",
                &[],
            ).await {
                Ok(rows) => rows.into_iter().map(|row| serde_json::json!({
                    "user": row.opt_text("user").ok().flatten(),
                    "model": row.text("model").unwrap_or_default(),
                    "requests": row.i64("requests").unwrap_or(0),
                    "input_tokens": row.i64("input_tokens").unwrap_or(0),
                    "output_tokens": row.i64("output_tokens").unwrap_or(0),
                    "cost_micros": row.i64("cost_micros").unwrap_or(0),
                })).collect::<Vec<_>>(),
                Err(error) => return error.into_response(),
            };
            let day_bucket = match s.db.dialect() {
                SqlDialect::Mysql => "CAST(a.created_at / 86400 AS SIGNED)",
                SqlDialect::Sqlite => "CAST(a.created_at / 86400 AS INTEGER)",
                SqlDialect::Postgres => "CAST(a.created_at / 86400 AS BIGINT)",
            };
            let daily_sql = format!(
                "SELECT {day_bucket} AS day_bucket, u.email AS user, a.model,
                        COUNT(*) AS requests, COALESCE(SUM(a.input_tokens), 0) AS input_tokens,
                        COALESCE(SUM(a.output_tokens), 0) AS output_tokens,
                        COALESCE(SUM(a.cost_micros), 0) AS cost_micros
                 FROM ai_usage a LEFT JOIN users u ON u.id = a.user_id
                 GROUP BY day_bucket, a.user_id, u.email, a.model ORDER BY day_bucket DESC LIMIT 1000"
            );
            let daily = match s.db.query(&daily_sql, &[]).await {
                Ok(rows) => rows.into_iter().map(|row| {
                    let bucket = row.i64("day_bucket").unwrap_or(0);
                    let day = chrono::DateTime::<Utc>::from_timestamp(bucket.saturating_mul(86_400), 0)
                        .map(|date| date.format("%Y-%m-%d").to_string())
                        .unwrap_or_default();
                    serde_json::json!({
                        "day":day,
                        "user":row.opt_text("user").ok().flatten(),
                        "model":row.text("model").unwrap_or_default(),
                        "requests":row.i64("requests").unwrap_or(0),
                        "input_tokens":row.i64("input_tokens").unwrap_or(0),
                        "output_tokens":row.i64("output_tokens").unwrap_or(0),
                        "cost_micros":row.i64("cost_micros").unwrap_or(0),
                    })
                }).collect::<Vec<_>>(),
                Err(error) => return error.into_response(),
            };
            Json(serde_json::json!({ "totals": totals, "groups": groups, "daily": daily })).into_response()
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/api/admin/migrations/pending", move |req| {
        let s = Arc::clone(&s);
        async move {
            if let Err(error) = authenticate_admin(&s, &req).await {
                return error.into_response();
            }
            match pending_migrations(s.db.as_ref()).await {
                Ok(pending) => {
                    let count = pending.len();
                    Json(serde_json::json!({ "pending": pending, "count": count })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    #[cfg(all(not(target_arch = "wasm32"), feature = "serve"))]
    let mut router = {
        let s = Arc::clone(&state);
        router.post("/api/admin/migrations/apply", move |req| {
            let s = Arc::clone(&s);
            async move {
                let actor = match authenticate_admin(&s, &req).await {
                    Ok(actor) => actor,
                    Err(error) => return error.into_response(),
                };
                match wasi_forge::db::run_migrations(s.db.as_ref(), crate::schema::MIGRATIONS).await
                {
                    Ok(applied) => {
                        audit_request(
                            &s,
                            &req,
                            Some(&actor.id),
                            "admin.migrations.apply",
                            None,
                            serde_json::json!({ "applied": applied }),
                        )
                        .await;
                        Json(serde_json::json!({ "applied": applied })).into_response()
                    }
                    Err(error) => error.into_response(),
                }
            }
        })?
    };
    #[cfg(not(all(not(target_arch = "wasm32"), feature = "serve")))]
    let mut router = {
        let s = Arc::clone(&state);
        router.post("/api/admin/migrations/apply", move |req| {
            let s = Arc::clone(&s);
            async move {
                if let Err(error) = authenticate_admin(&s, &req).await {
                    return error.into_response();
                }
                http::Response::builder()
                    .status(StatusCode::NOT_IMPLEMENTED)
                    .body(Bytes::from_static(
                        b"{\"error\":\"migration apply is native-only\"}",
                    ))
                    .unwrap_or_else(|_| Response::new(Bytes::new()))
            }
        })?
    };

    // GET /admin and all Mailflare-style Admin & Workspace sub-pages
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
        ("/audit-logs", "audit-logs"),
        ("/ai-usage", "ai-usage"),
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
                let branding = get_workspace_branding(s.db.as_ref()).await.ok();
                let general = if section_slug == "general" {
                    match load_general(s.db.as_ref()).await {
                        Ok(settings) => Some(settings),
                        Err(error) => return error.into_response(),
                    }
                } else {
                    None
                };
                let overview = if section_slug == "admin" {
                    let users_count = match scalar_count(
                        s.db.as_ref(),
                        "SELECT COUNT(*) AS count FROM users",
                    )
                    .await
                    {
                        Ok(value) => value,
                        Err(error) => return error.into_response(),
                    };
                    let mailbox_count = match scalar_count(
                        s.db.as_ref(),
                        "SELECT COUNT(*) AS count FROM mailboxes",
                    )
                    .await
                    {
                        Ok(value) => value,
                        Err(error) => return error.into_response(),
                    };
                    let domain_count = match scalar_count(
                        s.db.as_ref(),
                        "SELECT COUNT(*) AS count FROM domains",
                    )
                    .await
                    {
                        Ok(value) => value,
                        Err(error) => return error.into_response(),
                    };
                    let message_count = match scalar_count(
                        s.db.as_ref(),
                        "SELECT COUNT(*) AS count FROM messages",
                    )
                    .await
                    {
                        Ok(value) => value,
                        Err(error) => return error.into_response(),
                    };
                    let drive_bytes = match s
                        .db
                        .query_one(
                            "SELECT COALESCE(SUM(size_bytes), 0) AS bytes FROM drive_files",
                            &[],
                        )
                        .await
                    {
                        Ok(row) => row.and_then(|row| row.i64("bytes").ok()).unwrap_or(0),
                        Err(error) => return error.into_response(),
                    };
                    let attachment_bytes = match s
                        .db
                        .query_one(
                            "SELECT COALESCE(SUM(size_bytes), 0) AS bytes FROM attachments",
                            &[],
                        )
                        .await
                    {
                        Ok(row) => row.and_then(|row| row.i64("bytes").ok()).unwrap_or(0),
                        Err(error) => return error.into_response(),
                    };
                    let domain_rows = match s.db.query("SELECT name FROM domains ORDER BY name", &[]).await {
                        Ok(rows) => rows,
                        Err(error) => return error.into_response(),
                    };
                    let recent_audit_rows = match s.db.query(
                        "SELECT action, target_type, target_id, created_at FROM audit_logs ORDER BY created_at DESC LIMIT 5",
                        &[],
                    ).await {
                        Ok(rows) => rows,
                        Err(error) => return error.into_response(),
                    };
                    let pending = match pending_migrations(s.db.as_ref()).await {
                        Ok(pending) => pending,
                        Err(error) => return error.into_response(),
                    };
                    let storage_health = if s.store.list("backups", 1).await.is_ok() {
                        "Connected"
                    } else {
                        "Unavailable"
                    };
                    Some(crate::views::admin::AdminOverviewData {
                        users: users_count,
                        mailboxes: mailbox_count,
                        domains: domain_count,
                        messages: message_count,
                        storage_bytes: drive_bytes.saturating_add(attachment_bytes),
                        database: format!("{:?}", s.db.dialect()),
                        storage_health: storage_health.to_owned(),
                        queue_health: "Configured".to_owned(),
                        migration_apply_available: cfg!(all(
                            not(target_arch = "wasm32"),
                            feature = "serve"
                        )),
                        domain_transports: domain_rows
                            .into_iter()
                            .map(|row| {
                                (
                                    row.text("name").unwrap_or_default(),
                                    "Shared application transport".to_owned(),
                                )
                            })
                            .collect(),
                        pending_migrations: pending,
                        recent_audit: recent_audit_rows
                            .into_iter()
                            .map(|row| {
                                let target = match (
                                    row.opt_text("target_type").ok().flatten(),
                                    row.opt_text("target_id").ok().flatten(),
                                ) {
                                    (Some(kind), Some(id)) => format!("{kind}: {id}"),
                                    _ => "—".to_owned(),
                                };
                                (
                                    row.text("action").unwrap_or_default(),
                                    target,
                                    row.i64("created_at").unwrap_or(0),
                                )
                            })
                            .collect(),
                    })
                } else {
                    None
                };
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
                    general.as_ref(),
                    overview.as_ref(),
                ))
                .into_response()
            }
        })?;
    }

    // Mailbox-scoped inbox rules
    let s = Arc::clone(&state);
    let router = router.get("/api/rules", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let query: RuleMailboxQuery = match req.query() {
                Ok(query) => query,
                Err(_) => return settings_validation_response("mailbox_id", "is required"),
            };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::ReadOnly).await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&query.mailbox_id) {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            }
            match s.db.query(
                "SELECT id, mailbox_id, name, enabled, priority, match_mode, conditions_json, actions_json
                 FROM inbox_rules WHERE mailbox_id = ? ORDER BY priority, created_at, id",
                &[wasi_forge::db::SqlValue::from(query.mailbox_id.as_str())],
            ).await {
                Ok(rows) => {
                    let mut rules = Vec::with_capacity(rows.len());
                    for row in &rows {
                        match decode_inbox_rule(row) {
                            Ok(rule) => rules.push(rule),
                            Err(error) => return error.into_response(),
                        }
                    }
                    Json(serde_json::json!({ "rules": rules })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/rules", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let input: RuleInput = match req.json() {
                Ok(input) => input,
                Err(_) => return settings_validation_response("rule", "invalid JSON payload"),
            };
            if let Err(response) = validate_rule_input(&input) {
                return response;
            }
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope,
                Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            }
            for action in &input.actions {
                if action.kind == RuleActionKind::MoveToFolder {
                    let folder = s.db.query_one(
                        "SELECT id FROM folders WHERE mailbox_id = ? AND (id = ? OR slug = ?)",
                        &[wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()), wasi_forge::db::SqlValue::from(action.value.as_str()), wasi_forge::db::SqlValue::from(action.value.as_str())],
                    ).await;
                    if !matches!(folder, Ok(Some(_))) {
                        return settings_validation_response("actions", "move target must be a folder in this mailbox");
                    }
                }
            }
            let id = match password::generate_opaque_token("rule") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let conditions = serde_json::to_string(&input.conditions).unwrap_or_default();
            let actions = serde_json::to_string(&input.actions).unwrap_or_default();
            let mode = match input.match_mode { RuleMatchMode::All => "all", RuleMatchMode::Any => "any" };
            let now = s.clock.now_unix();
            match s.db.execute(
                "INSERT INTO inbox_rules (id, user_id, mailbox_id, name, enabled, priority, match_mode, conditions_json, actions_json, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                &[
                    wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(user.id.as_str()),
                    wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()), wasi_forge::db::SqlValue::from(input.name.trim()),
                    wasi_forge::db::SqlValue::from(input.enabled), wasi_forge::db::SqlValue::from(input.priority),
                    wasi_forge::db::SqlValue::from(mode), wasi_forge::db::SqlValue::from(conditions.as_str()),
                    wasi_forge::db::SqlValue::from(actions.as_str()), wasi_forge::db::SqlValue::from(now), wasi_forge::db::SqlValue::from(now),
                ],
            ).await {
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.rule.create", Some(("rule", &id)), serde_json::json!({ "mailbox_id": input.mailbox_id })).await;
                    let mut response = Json(serde_json::json!({ "id": id })).into_response();
                    *response.status_mut() = StatusCode::CREATED;
                    response
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.put("/api/rules/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await {
                Ok(user) => user,
                Err(error) => return error.into_response(),
            };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let input: RuleInput = match req.json() { Ok(input) => input, Err(_) => return settings_validation_response("rule", "invalid JSON payload") };
            if let Err(response) = validate_rule_input(&input) { return response; }
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            for action in &input.actions {
                if action.kind == RuleActionKind::MoveToFolder {
                    let folder = s.db.query_one(
                        "SELECT id FROM folders WHERE mailbox_id = ? AND (id = ? OR slug = ?)",
                        &[wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()), wasi_forge::db::SqlValue::from(action.value.as_str()), wasi_forge::db::SqlValue::from(action.value.as_str())],
                    ).await;
                    if !matches!(folder, Ok(Some(_))) {
                        return settings_validation_response("actions", "move target must be a folder in this mailbox");
                    }
                }
            }
            let mode = match input.match_mode { RuleMatchMode::All => "all", RuleMatchMode::Any => "any" };
            let conditions = serde_json::to_string(&input.conditions).unwrap_or_default();
            let actions = serde_json::to_string(&input.actions).unwrap_or_default();
            match s.db.execute(
                "UPDATE inbox_rules SET name = ?, enabled = ?, priority = ?, match_mode = ?, conditions_json = ?, actions_json = ?, updated_at = ?
                 WHERE id = ? AND mailbox_id = ?",
                &[
                    wasi_forge::db::SqlValue::from(input.name.trim()), wasi_forge::db::SqlValue::from(input.enabled),
                    wasi_forge::db::SqlValue::from(input.priority), wasi_forge::db::SqlValue::from(mode),
                    wasi_forge::db::SqlValue::from(conditions.as_str()), wasi_forge::db::SqlValue::from(actions.as_str()),
                    wasi_forge::db::SqlValue::from(s.clock.now_unix()), wasi_forge::db::SqlValue::from(id.as_str()),
                    wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()),
                ],
            ).await {
                Ok(0) => ForgeError::NotFound("rule not found".to_owned()).into_response(),
                Ok(_) => {
                    audit_request(&s, &req, Some(&user.id), "settings.rule.update", Some(("rule", &id)), serde_json::json!({})).await;
                    Json(serde_json::json!({ "saved": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.delete("/api/rules/:id", move |req| {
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
            let Some(rule) = (match s
                .db
                .query_one(
                    "SELECT mailbox_id FROM inbox_rules WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(rule) => rule,
                Err(error) => return error.into_response(),
            }) else {
                return ForgeError::NotFound("rule not found".to_owned()).into_response();
            };
            let mailbox_id = match rule.text("mailbox_id") {
                Ok(id) => id,
                Err(error) => return error.into_response(),
            };
            let scope =
                match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess)
                    .await
                {
                    Ok(scope) => scope,
                    Err(error) => return error.into_response(),
                };
            if !scope.contains(&mailbox_id) {
                return ForgeError::NotFound("rule not found".to_owned()).into_response();
            }
            match s
                .db
                .execute(
                    "DELETE FROM inbox_rules WHERE id = ? AND mailbox_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(mailbox_id.as_str()),
                    ],
                )
                .await
            {
                Ok(_) => {
                    audit_request(
                        &s,
                        &req,
                        Some(&user.id),
                        "settings.rule.delete",
                        Some(("rule", &id)),
                        serde_json::json!({}),
                    )
                    .await;
                    Json(serde_json::json!({ "deleted": true })).into_response()
                }
                Err(error) => error.into_response(),
            }
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/rules/reorder", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let input: RuleReorderInput = match req.json() { Ok(input) => input, Err(_) => return settings_validation_response("ids", "invalid JSON payload") };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            let rows = match s.db.query("SELECT id FROM inbox_rules WHERE mailbox_id = ?", &[wasi_forge::db::SqlValue::from(input.mailbox_id.as_str())]).await {
                Ok(rows) => rows, Err(error) => return error.into_response(),
            };
            let current: BTreeSet<String> = rows.iter().filter_map(|row| row.text("id").ok()).collect();
            let requested: BTreeSet<String> = input.ids.iter().cloned().collect();
            if current != requested || requested.len() != input.ids.len() {
                return settings_validation_response("ids", "must contain each mailbox rule exactly once");
            }
            for (index, id) in input.ids.iter().enumerate() {
                let priority = i64::try_from(index).unwrap_or(0).saturating_mul(10);
                if let Err(error) = s.db.execute("UPDATE inbox_rules SET priority = ?, updated_at = ? WHERE id = ? AND mailbox_id = ?", &[
                    wasi_forge::db::SqlValue::from(priority), wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                    wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()),
                ]).await { return error.into_response(); }
            }
            audit_request(&s, &req, Some(&user.id), "settings.rule.reorder", Some(("mailbox", &input.mailbox_id)), serde_json::json!({ "count": input.ids.len() })).await;
            Json(serde_json::json!({ "saved": true })).into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.post("/api/rules/:id/apply", move |req| {
        let s = Arc::clone(&s);
        async move {
            let user = match authenticate(&s, &req).await { Ok(user) => user, Err(error) => return error.into_response() };
            let id = match req.path_params().require("id") { Ok(id) => id.to_owned(), Err(error) => return error.into_response() };
            let input: RuleApplyInput = match req.json() { Ok(input) => input, Err(_) => return settings_validation_response("mailbox_id", "is required") };
            let scope = match resolve_mailbox_scope(s.db.as_ref(), &user.id, MailboxPermission::FullAccess).await {
                Ok(scope) => scope, Err(error) => return error.into_response(),
            };
            if !scope.contains(&input.mailbox_id) { return ForgeError::NotFound("mailbox not found".to_owned()).into_response(); }
            let row = match s.db.query_one(
                "SELECT id, mailbox_id, name, enabled, priority, match_mode, conditions_json, actions_json
                 FROM inbox_rules WHERE id = ? AND mailbox_id = ?",
                &[wasi_forge::db::SqlValue::from(id.as_str()), wasi_forge::db::SqlValue::from(input.mailbox_id.as_str())],
            ).await {
                Ok(Some(row)) => row, Ok(None) => return ForgeError::NotFound("rule not found".to_owned()).into_response(),
                Err(error) => return error.into_response(),
            };
            let rule = match decode_inbox_rule(&row) { Ok(rule) => rule, Err(error) => return error.into_response() };
            let messages = match s.db.query(
                "SELECT m.id, m.folder_id, m.sender_address, m.recipient_addresses, m.cc_addresses, m.subject, m.body_text, m.is_read, m.is_starred,
                        EXISTS(SELECT 1 FROM attachments a WHERE a.message_id = m.id) AS has_attachment
                 FROM messages m WHERE m.mailbox_id = ? ORDER BY m.received_at, m.id",
                &[wasi_forge::db::SqlValue::from(input.mailbox_id.as_str())],
            ).await {
                Ok(rows) => rows, Err(error) => return error.into_response(),
            };
            let mut applied = 0_u64;
            for message in messages {
                let facts = MessageFacts {
                    from: message.text("sender_address").unwrap_or_default(),
                    to: message.text("recipient_addresses").unwrap_or_default(),
                    cc: message.text("cc_addresses").unwrap_or_default(),
                    subject: message.text("subject").unwrap_or_default(),
                    body: message.text("body_text").unwrap_or_default(),
                    has_attachment: message.bool("has_attachment").unwrap_or(false),
                    size_bytes: 0,
                };
                if !evaluate(&rule, &facts) { continue; }
                let message_id = message.text("id").unwrap_or_default();
                let current_folder = message.text("folder_id").unwrap_or_default();
                let effects = match apply_rule_actions(
                    s.db.as_ref(), &input.mailbox_id, &rule.actions, &current_folder,
                    message.bool("is_read").unwrap_or(false), message.bool("is_starred").unwrap_or(false),
                ).await {
                    Ok(effects) => effects, Err(error) => return error.into_response(),
                };
                if let Err(error) = s.db.execute(
                    "UPDATE messages SET folder_id = ?, is_read = ?, is_starred = ? WHERE id = ? AND mailbox_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(effects.folder_id.as_str()), wasi_forge::db::SqlValue::from(effects.is_read),
                        wasi_forge::db::SqlValue::from(effects.is_starred), wasi_forge::db::SqlValue::from(message_id.as_str()),
                        wasi_forge::db::SqlValue::from(input.mailbox_id.as_str()),
                    ],
                ).await { return error.into_response(); }
                applied = applied.saturating_add(1);
            }
            audit_request(&s, &req, Some(&user.id), "settings.rule.apply", Some(("rule", &id)), serde_json::json!({ "messages": applied })).await;
            Json(serde_json::json!({ "applied": applied })).into_response()
        }
    })?;

    // GET /settings
    let s = Arc::clone(&state);
    let router = router.get("/settings", move |req| {
        let s = Arc::clone(&s);
        async move {
            if authenticate(&s, &req).await.is_err() {
                return Redirect::found("/login").into_response();
            }
            Redirect::found("/settings/account").into_response()
        }
    })?;
    let s = Arc::clone(&state);
    let router = router.get("/settings/mailboxes/:id", move |req| {
        let s = Arc::clone(&s);
        async move {
            let Ok(user) = authenticate(&s, &req).await else {
                return Redirect::found("/login").into_response();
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
            if !scope.contains(&id) {
                return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
            }
            let mailbox = match s
                .db
                .query_one(
                    "SELECT address, display_name FROM mailboxes WHERE id = ?",
                    &[wasi_forge::db::SqlValue::from(id.as_str())],
                )
                .await
            {
                Ok(Some(mailbox)) => mailbox,
                Ok(None) => {
                    return ForgeError::NotFound("mailbox not found".to_owned()).into_response();
                }
                Err(error) => return error.into_response(),
            };
            let address = mailbox.text("address").unwrap_or_default();
            let display_name = mailbox.text("display_name").unwrap_or_default();
            let permission = match s
                .db
                .query_one(
                    "SELECT permission FROM mailbox_members WHERE mailbox_id = ? AND user_id = ?",
                    &[
                        wasi_forge::db::SqlValue::from(id.as_str()),
                        wasi_forge::db::SqlValue::from(user.id.as_str()),
                    ],
                )
                .await
            {
                Ok(Some(row)) => row.text("permission").unwrap_or_default(),
                Ok(None) => String::new(),
                Err(error) => return error.into_response(),
            };
            let mailboxes = list_accessible_mailboxes(s.db.as_ref(), &user.id)
                .await
                .unwrap_or_default();
            let folders = list_folders(s.db.as_ref(), &scope)
                .await
                .unwrap_or_default();
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            let active_nav = "settings:mailboxes";
            let ctx = ShellContext {
                user: &user,
                mailboxes: &mailboxes,
                folders: &folders,
                active_mailbox_id: Some(&id),
                active_nav,
                branding: branding.as_ref(),
                shortcuts_enabled: get_prefs(s.db.as_ref(), &user.id)
                    .await
                    .map(|p| p.shortcuts_enabled)
                    .unwrap_or(true),
            };
            Html(render_mailbox_detail_page(
                &ctx,
                &id,
                &address,
                &display_name,
                permission == "full_access",
            ))
            .into_response()
        }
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
                return ForgeError::NotFound("settings page not found".to_owned()).into_response();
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
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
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
    let router = router.get("/login/mfa", move |req| {
        let s = Arc::clone(&s);
        async move {
            let Some(challenge) = req.cookie(MFA_CHALLENGE_COOKIE) else {
                return Redirect::see_other("/login").into_response();
            };
            let hash = password::hash_token_sha256(&challenge);
            match s
                .db
                .query_one(
                    "SELECT id FROM login_mfa_challenges
                     WHERE token_hash = ? AND used_at IS NULL AND expires_at > ? AND attempts < 5",
                    &[
                        wasi_forge::db::SqlValue::from(hash.as_str()),
                        wasi_forge::db::SqlValue::from(s.clock.now_unix()),
                    ],
                )
                .await
            {
                Ok(Some(_)) => Html(
                    r#"<!doctype html><html lang="en" data-theme="dark"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Verify sign-in — WASI Mailer</title><link rel="stylesheet" href="/static/app.css"></head><body><main class="login-shell"><section class="login-card"><h1>Verify it’s you</h1><p class="login-sub">Enter an authenticator code or a recovery code to finish signing in.</p><form method="post" action="/login/mfa" class="form-stack"><label class="field-label" for="code">Verification code</label><input class="input" id="code" name="code" autocomplete="one-time-code" inputmode="numeric" required autofocus><button class="pill-btn primary" type="submit">Continue</button></form><button class="pill-btn" type="button" id="mfa-passkey" data-mfa="true">Use a passkey</button><p class="login-sub" id="passkey-login-status" role="status" aria-live="polite"></p></section></main><script src="/static/app.js" defer></script></body></html>"#.to_owned(),
                )
                .into_response(),
                Ok(None) => Redirect::see_other("/login").into_response(),
                Err(error) => error.into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.post("/login/mfa", move |req| {
        let s = Arc::clone(&s);
        async move {
            #[derive(Deserialize)]
            struct MfaCode {
                code: String,
            }
            let body: MfaCode = match req.form() {
                Ok(body) => body,
                Err(_) => return Redirect::see_other("/login").into_response(),
            };
            match complete_mfa_login(&s, &req, &body.code).await {
                Ok((user, cookie)) => {
                    let target = if user_needs_onboarding(&s, &user).await {
                        "/onboarding"
                    } else {
                        "/inbox"
                    };
                    let mut response = Redirect::see_other(target).into_response();
                    append_header(&mut response, header::SET_COOKIE, &cookie);
                    append_header(
                        &mut response,
                        header::SET_COOKIE,
                        &clear_session_cookie(MFA_CHALLENGE_COOKIE, s.secure_cookies),
                    );
                    response
                }
                Err(_) => Redirect::see_other("/login/mfa?error=1").into_response(),
            }
        }
    })?;

    let s = Arc::clone(&state);
    let router = router.get("/login", move |req| {
        let s = Arc::clone(&s);
        async move {
            match first_run_setup_available(&s).await {
                Ok(true) => return Redirect::see_other("/setup").into_response(),
                Ok(false) => {}
                Err(error) => return error.into_response(),
            }
            if let Ok(user) = authenticate(&s, &req).await {
                let target = if user_needs_onboarding(&s, &user).await {
                    "/onboarding"
                } else {
                    "/inbox"
                };
                return Redirect::found(target).into_response();
            }
            let branding = get_workspace_branding(s.db.as_ref()).await.ok();
            Html(render_login_page(
                None,
                signup_open(&s).await,
                branding.as_ref(),
            ))
            .into_response()
        }
    })?;

    let router = crate::api_v1::register(router, Arc::clone(&state))?;
    Ok(router)
}
