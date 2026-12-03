//! Cloudflare Workers entrypoints (`fetch`, `email`, `queue`) under `feature = "workers"`.

use std::sync::Arc;
use worker::wasm_bindgen;

use bytes::Bytes;
use wasi_forge::db::Database;
use wasi_forge::db::d1::D1Adapter;
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::mail::{MailTransport, OutboundEmail, SendReceipt};
use wasi_forge::queue::{QueueOutcome, QueueProducer, WorkersQueueProducer};
use wasi_forge::rate_limit::{MemoryRateLimiter, RateLimitDecision, RateLimiter};
use wasi_forge::realtime::{EventPublisher, MemoryEventBus, RealtimeEvent};
use wasi_forge::runtime::workers::handle_worker_request;
use wasi_forge::storage::{ObjectStore, r2::R2Store};
use worker::MessageExt;

use crate::import::process_import_job_chunk;
use crate::inbound::{InboundJob, ingest_raw_email};
use crate::outbound::process_outbound_job;
use crate::providers::DomainTransportResolver;
use crate::routes::{AppState, Clock, build_router};
use crate::storage_s3::{S3Config, S3Store};

struct WorkersQueueRouter {
    inbound: worker::Queue,
    outbound: worker::Queue,
    agent: worker::Queue,
}

#[async_trait::async_trait(?Send)]
impl QueueProducer for WorkersQueueRouter {
    async fn enqueue(
        &self,
        queue_name: &str,
        payload: Bytes,
        idempotency_key: Option<&str>,
    ) -> Result<String> {
        let queue = match queue_name {
            "inbound" => &self.inbound,
            "outbound" => &self.outbound,
            "agent" => &self.agent,
            _ => return Err(ForgeError::BadRequest("unknown Workers queue".to_owned())),
        };
        let id = wasi_forge::auth::password::generate_opaque_token("qmsg")?;
        let text = String::from_utf8(payload.to_vec()).map_err(|error| {
            ForgeError::BadRequest(format!("queue payload is not UTF-8: {error}"))
        })?;
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
            ForgeError::BadRequest(format!("queue payload is not JSON: {error}"))
        })?;
        let delay = value
            .get("delaySeconds")
            .and_then(serde_json::Value::as_u64)
            .map(|seconds| seconds.min(u64::from(u32::MAX)) as u32);
        let envelope = serde_json::json!({
            "id": id,
            "idempotency_key": idempotency_key,
            "payload": text
        });
        let result = if let Some(delay) = delay {
            queue
                .send(
                    worker::MessageBuilder::new(envelope)
                        .delay_seconds(delay)
                        .build(),
                )
                .await
        } else {
            queue.send(envelope).await
        };
        result
            .map_err(|error| ForgeError::Internal(format!("Workers queue send failed: {error}")))?;
        Ok(id)
    }
}

async fn enqueue_outbound_retry(
    queues: &WorkersQueueRouter,
    message_id: &str,
    delay_secs: i64,
) -> Result<()> {
    let payload = serde_json::json!({
        "kind": "outbound",
        "message_id": message_id,
        "delaySeconds": delay_secs.max(0)
    });
    queues
        .enqueue(
            "outbound",
            Bytes::from(serde_json::to_vec(&payload).map_err(|error| {
                ForgeError::Internal(format!("serialize outbound retry: {error}"))
            })?),
            Some(message_id),
        )
        .await?;
    Ok(())
}

struct WorkersRateLimiter(worker::RateLimiter);

#[async_trait::async_trait(?Send)]
impl RateLimiter for WorkersRateLimiter {
    async fn check(
        &self,
        key: &str,
        _limit: u32,
        _window_secs: u64,
        _now_unix: i64,
    ) -> Result<RateLimitDecision> {
        let outcome = self.0.limit(key.to_owned()).await.map_err(|error| {
            ForgeError::Internal(format!("Workers rate-limit check failed: {error}"))
        })?;
        Ok(RateLimitDecision {
            allowed: outcome.success,
            remaining: u32::from(outcome.success),
            reset_after_secs: 60,
        })
    }
}

struct WorkersEventPublisher {
    db: Arc<D1Adapter>,
    namespace: worker::ObjectNamespace,
}

#[async_trait::async_trait(?Send)]
impl EventPublisher for WorkersEventPublisher {
    async fn publish(&self, event: RealtimeEvent) -> Result<()> {
        let Some(mailbox_id) = event.topic.strip_prefix("mailbox:") else {
            return Ok(());
        };
        let users = self
            .db
            .query(
                "SELECT DISTINCT user_id FROM mailbox_members WHERE mailbox_id = ?",
                &[wasi_forge::db::SqlValue::from(mailbox_id)],
            )
            .await?;
        let payload = serde_json::to_string(&event)
            .map_err(|error| ForgeError::Internal(format!("serialize realtime event: {error}")))?;
        for user in users {
            let user_id = user.text("user_id")?;
            let stub = self.namespace.get_by_name(&user_id).map_err(|error| {
                ForgeError::Internal(format!("resolve realtime Durable Object: {error}"))
            })?;
            let mut init = worker::RequestInit::new();
            init.with_method(worker::Method::Post)
                .with_body(Some(worker::wasm_bindgen::JsValue::from_str(&payload)));
            let mut request =
                worker::Request::new_with_init("https://mailbox-realtime/publish", &init).map_err(
                    |error| ForgeError::Internal(format!("build realtime request: {error}")),
                )?;
            request
                .headers_mut()
                .map_err(|error| ForgeError::Internal(format!("set realtime headers: {error}")))?
                .set("content-type", "application/json")
                .map_err(|error| {
                    ForgeError::Internal(format!("set realtime content type: {error}"))
                })?;
            stub.fetch_with_request(request).await.map_err(|error| {
                ForgeError::Internal(format!("publish realtime event: {error}"))
            })?;
        }
        Ok(())
    }

    async fn recent_for_topics(
        &self,
        _topics: &[String],
        _since_unix: i64,
    ) -> Result<Vec<RealtimeEvent>> {
        Ok(Vec::new())
    }
}

/// Per-user WebSocket fan-out used by Cloudflare Workers.
#[worker::durable_object]
pub struct MailboxRealtime {
    state: worker::State,
}

impl worker::DurableObject for MailboxRealtime {
    fn new(state: worker::State, _env: worker::Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, mut request: worker::Request) -> worker::Result<worker::Response> {
        if request.path() == "/publish" && request.method() == worker::Method::Post {
            let event = request.text().await?;
            for websocket in self.state.get_websockets() {
                let _ = websocket.send_with_str(&event);
            }
            return worker::Response::ok("published");
        }
        if request.path() == "/connect" {
            let pair = worker::WebSocketPair::new()?;
            self.state.accept_web_socket(&pair.server);
            return worker::Response::from_websocket(pair.client);
        }
        worker::Response::error("not found", 404)
    }
}

async fn realtime_upgrade(
    request: worker::Request,
    env: &worker::Env,
    db: &dyn Database,
) -> worker::Result<worker::Response> {
    if request
        .headers()
        .get("upgrade")
        .ok()
        .flatten()
        .is_none_or(|value| !value.eq_ignore_ascii_case("websocket"))
    {
        return worker::Response::error("WebSocket upgrade required", 426);
    }
    let origin = request.headers().get("origin")?.unwrap_or_default();
    if origin != request.url()?.origin().ascii_serialization() {
        return worker::Response::error("forbidden", 403);
    }
    let cookie = request
        .headers()
        .get("cookie")
        .ok()
        .flatten()
        .unwrap_or_default();
    let token = cookie.split(';').find_map(|cookie| {
        let (name, value) = cookie.trim().split_once('=')?;
        (name == wasi_forge::auth::DEFAULT_SESSION_COOKIE).then_some(value)
    });
    let Some(token) = token else {
        return worker::Response::error("unauthorized", 401);
    };
    let token_hash = wasi_forge::auth::password::hash_token_sha256(token);
    let now = (worker::Date::now().as_millis() / 1_000) as i64;
    let user = db
        .query_one(
            "SELECT s.user_id FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = ? AND s.expires_at > ? AND u.disabled = FALSE",
            &[
                wasi_forge::db::SqlValue::from(token_hash),
                wasi_forge::db::SqlValue::from(now),
            ],
        )
        .await
        .map_err(|error| worker::Error::RustError(error.to_string()))?;
    let Some(user) = user else {
        return worker::Response::error("unauthorized", 401);
    };
    let user_id = user
        .text("user_id")
        .map_err(|error| worker::Error::RustError(error.to_string()))?;
    let namespace = env.durable_object("MAILBOX_REALTIME")?;
    let stub = namespace.get_by_name(&user_id)?;
    let internal = worker::Request::new("https://mailbox-realtime/connect", worker::Method::Get)?;
    stub.fetch_with_request(internal).await
}

fn worker_env_value(env: &worker::Env, name: &str) -> Option<String> {
    env.secret(name)
        .ok()
        .map(|value| value.to_string())
        .or_else(|| env.var(name).ok().map(|value| value.to_string()))
}

fn configured_store(env: &worker::Env) -> worker::Result<Arc<dyn ObjectStore>> {
    let storage = worker_env_value(env, "WASI_MAILER_STORAGE").unwrap_or_default();
    if storage.is_empty() || storage.eq_ignore_ascii_case("r2") {
        return Ok(Arc::new(R2Store::new(env.bucket("BUCKET")?)));
    }
    if !storage.eq_ignore_ascii_case("s3") {
        return Err(worker::Error::RustError(
            "WASI_MAILER_STORAGE must be `r2` or `s3`".to_owned(),
        ));
    }
    let required = |name: &str| {
        worker_env_value(env, name)
            .ok_or_else(|| worker::Error::RustError(format!("missing storage setting {name}")))
    };
    let config = S3Config::from_values(
        &required("S3_ENDPOINT")?,
        &required("S3_REGION")?,
        &required("S3_BUCKET")?,
        &required("S3_ACCESS_KEY_ID")?,
        &required("S3_SECRET_ACCESS_KEY")?,
        &worker_env_value(env, "S3_PATH_STYLE").unwrap_or_else(|| "false".to_owned()),
    )
    .map_err(|error| worker::Error::RustError(error.to_string()))?;
    let http: Arc<dyn wasi_forge::http_client::HttpClient> =
        Arc::new(wasi_forge::http_client::WorkersHttpClient);
    Ok(Arc::new(S3Store::new(http, config)))
}

struct WorkersMailTransport(worker::SendEmail);

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl MailTransport for WorkersMailTransport {
    async fn send(&self, email: OutboundEmail) -> Result<SendReceipt> {
        let raw_mime = String::from_utf8_lossy(&email.raw_mime);
        let mut provider_message_id = None;
        for recipient in &email.envelope_to {
            let message = worker::EmailMessage::new(&email.envelope_from, recipient, &raw_mime)
                .map_err(|error| {
                    ForgeError::Internal(format!("create worker email failed: {error:?}"))
                })?;
            let receipt = self.0.send(&message).await.map_err(|error| {
                ForgeError::Internal(format!("send worker email failed: {error:?}"))
            })?;
            provider_message_id = Some(receipt.message_id());
        }
        let Some(provider_message_id) = provider_message_id else {
            return Err(ForgeError::BadRequest(
                "outbound email must have at least one recipient".to_owned(),
            ));
        };
        Ok(SendReceipt {
            provider_message_id,
        })
    }
}

struct WorkersClock;

impl Clock for WorkersClock {
    fn now_unix(&self) -> i64 {
        (worker::Date::now().as_millis() / 1_000) as i64
    }
}

/// Cloudflare Workers HTTP `fetch` handler for WASI Mailer.
#[worker::event(fetch)]
pub async fn fetch(
    req: worker::Request,
    env: worker::Env,
    _ctx: worker::Context,
) -> worker::Result<worker::Response> {
    let websocket = req.path() == "/api/realtime/ws";
    let d1 = env.d1("DB")?;
    let store = configured_store(&env)?;
    let app_secret = env
        .secret("APP_SECRET")
        .ok()
        .map(|value| value.to_string())
        .or_else(|| env.var("APP_SECRET").ok().map(|value| value.to_string()));
    let mail_transport = Arc::new(WorkersMailTransport(env.send_email("OUTBOUND_EMAIL")?));
    let queue = Arc::new(WorkersQueueRouter {
        inbound: env.queue("INBOUND_QUEUE")?,
        outbound: env.queue("OUTBOUND_QUEUE")?,
        agent: env.queue("AGENT_QUEUE")?,
    });
    let db = Arc::new(D1Adapter::new(d1));
    let provider_http: Arc<dyn wasi_forge::http_client::HttpClient> =
        Arc::new(wasi_forge::http_client::WorkersHttpClient);
    let secret_is_default = app_secret
        .as_deref()
        .is_none_or(|secret| secret.trim().is_empty());
    let secret_key = crate::secret_box::key_from_secret(app_secret.as_deref());
    let relay_secret = env
        .secret("RELAY_SECRET")
        .ok()
        .map(|value| value.to_string())
        .or_else(|| env.var("RELAY_SECRET").ok().map(|value| value.to_string()))
        .map(String::into_bytes);
    let transport_resolver = Arc::new(DomainTransportResolver::with_runtime(
        Arc::clone(&db) as Arc<dyn Database>,
        mail_transport,
        Arc::clone(&provider_http),
        secret_key,
    ));
    if let Ok(binding) = env.send_email("EMAIL") {
        transport_resolver
            .register("cloudflare", Arc::new(WorkersMailTransport(binding)))
            .map_err(|error| worker::Error::RustError(error.to_string()))?;
    }
    let rate_limiter: Arc<dyn RateLimiter> = env
        .rate_limiter("WASI_MAILER_RATE_LIMIT")
        .map(|binding| Arc::new(WorkersRateLimiter(binding)) as Arc<dyn RateLimiter>)
        .unwrap_or_else(|_| Arc::new(MemoryRateLimiter::new()));
    let events: Arc<dyn EventPublisher> = env
        .durable_object("MAILBOX_REALTIME")
        .map(|namespace| {
            Arc::new(WorkersEventPublisher {
                db: Arc::clone(&db),
                namespace,
            }) as Arc<dyn EventPublisher>
        })
        .unwrap_or_else(|_| Arc::new(MemoryEventBus::default()));
    let state = Arc::new(AppState {
        db: Arc::clone(&db) as Arc<dyn Database>,
        store,
        queue,
        transport_resolver,
        provider_http,
        workers_ai: env.ai("AI").ok(),
        vapid_subject: worker_env_value(&env, "WASI_MAILER_VAPID_SUBJECT"),
        cloudflare_api_token: worker_env_value(&env, "CLOUDFLARE_API_TOKEN"),
        rate_limiter,
        events,
        clock: Arc::new(WorkersClock),
        secure_cookies: true,
        secret_key,
        secret_is_default,
        relay_secret,
        allowed_origins: Vec::new(),
    });
    if websocket {
        return realtime_upgrade(req, &env, db.as_ref()).await;
    }
    let router = build_router(state)
        .map_err(|e| worker::Error::RustError(format!("router build failed: {e}")))?;
    handle_worker_request(req, &router).await
}

/// Cloudflare Email Routing `email` handler: stores raw `.eml` in R2 and enqueues to `INBOUND_QUEUE`.
#[worker::event(email)]
pub async fn email(
    message: worker::ForwardableEmailMessage,
    env: worker::Env,
    _ctx: worker::Context,
) -> worker::Result<()> {
    let db = D1Adapter::new(env.d1("DB")?);
    let queue = env.queue("INBOUND_QUEUE")?;
    let store = configured_store(&env)?;
    let producer = WorkersQueueProducer::new(queue);

    let from = message.from();
    let to = message.to();
    let decision = match crate::routing::evaluate(&db, &from, &to).await {
        Ok(decision) => decision,
        Err(error) => {
            message.set_reject(&error.public_message());
            return Ok(());
        }
    };
    match decision.decision.as_str() {
        "reject" => {
            message.set_reject("Message rejected by domain routing policy");
            return Ok(());
        }
        "forward" => {
            let Some(destination) = decision
                .forward_to
                .as_deref()
                .filter(|address| wasi_forge::validation::is_valid_email(address))
            else {
                message.set_reject("Message forwarding destination is not configured");
                return Ok(());
            };
            if message.forward(destination).await.is_err() {
                message.set_reject("Message forwarding destination is not verified");
            }
            return Ok(());
        }
        "deliver" => {}
        _ => {
            message.set_reject("Unknown or unconfigured recipient");
            return Ok(());
        }
    }
    let raw_bytes = worker::Response::from_body(worker::ResponseBody::Stream(message.raw()))?
        .bytes()
        .await?;
    let now = (worker::Date::now().as_millis() / 1_000) as i64;

    if let Err(err) = ingest_raw_email(
        store.as_ref(),
        &producer,
        &from,
        &to,
        Bytes::from(raw_bytes),
        now,
    )
    .await
    {
        message.set_reject(&err.public_message());
    }
    Ok(())
}

/// Cloudflare Queues consumer for inbound, outbound, and agent batches.
#[worker::event(queue)]
pub async fn queue(
    batch: worker::MessageBatch<serde_json::Value>,
    env: worker::Env,
    _ctx: worker::Context,
) -> worker::Result<()> {
    let db = Arc::new(D1Adapter::new(env.d1("DB")?));
    let store = configured_store(&env)?;
    let mail_transport: Arc<dyn MailTransport> =
        Arc::new(WorkersMailTransport(env.send_email("OUTBOUND_EMAIL")?));
    let queues = WorkersQueueRouter {
        inbound: env.queue("INBOUND_QUEUE")?,
        outbound: env.queue("OUTBOUND_QUEUE")?,
        agent: env.queue("AGENT_QUEUE")?,
    };
    let app_secret = env
        .secret("APP_SECRET")
        .ok()
        .map(|value| value.to_string())
        .or_else(|| env.var("APP_SECRET").ok().map(|value| value.to_string()));
    let secret_key = crate::secret_box::key_from_secret(app_secret.as_deref());
    let provider_http: Arc<dyn wasi_forge::http_client::HttpClient> =
        Arc::new(wasi_forge::http_client::WorkersHttpClient);
    let workers_ai = env.ai("AI").ok();
    let transport_resolver = DomainTransportResolver::with_runtime(
        Arc::clone(&db) as Arc<dyn Database>,
        mail_transport,
        Arc::clone(&provider_http),
        secret_key,
    );
    if let Ok(binding) = env.send_email("EMAIL") {
        transport_resolver
            .register("cloudflare", Arc::new(WorkersMailTransport(binding)))
            .map_err(|error| worker::Error::RustError(error.to_string()))?;
    }

    let queue_name = batch.queue();
    if queue_name == "wasi-mailer-agent" {
        for msg in batch.messages()? {
            let payload_str = msg
                .body()
                .get("payload")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            let job_id = serde_json::from_str::<serde_json::Value>(payload_str)
                .ok()
                .and_then(|payload| {
                    payload
                        .get("job_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                });
            let Some(job_id) = job_id else {
                msg.ack();
                continue;
            };
            let now = (worker::Date::now().as_millis() / 1_000) as i64;
            match crate::agent::process_queued_job_with_binding(
                db.as_ref(),
                &job_id,
                now,
                None,
                provider_http.as_ref(),
                &secret_key,
                workers_ai.as_ref(),
            )
            .await
            {
                Ok(_) => msg.ack(),
                Err(_) => msg.retry(),
            }
        }
        return Ok(());
    }
    for msg in batch.messages()? {
        let payload_str = msg
            .body()
            .get("payload")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload_str)
            && value.get("kind").and_then(serde_json::Value::as_str) == Some("outbound")
        {
            let Some(message_id) = value.get("message_id").and_then(serde_json::Value::as_str)
            else {
                msg.ack();
                continue;
            };
            let now = (worker::Date::now().as_millis() / 1_000) as i64;
            let Some(row) = db
                .query_one(
                    "SELECT status, next_attempt_at FROM outbound_jobs WHERE message_id = ?",
                    &[wasi_forge::db::SqlValue::from(message_id)],
                )
                .await
                .ok()
                .flatten()
            else {
                msg.ack();
                continue;
            };
            if row
                .opt_i64("next_attempt_at")
                .ok()
                .flatten()
                .is_some_and(|due| due > now)
            {
                let delay = row
                    .opt_i64("next_attempt_at")
                    .ok()
                    .flatten()
                    .unwrap_or(now)
                    .saturating_sub(now);
                if enqueue_outbound_retry(&queues, message_id, delay)
                    .await
                    .is_ok()
                {
                    msg.ack();
                } else {
                    msg.retry();
                }
                continue;
            }
            match process_outbound_job(
                db.as_ref(),
                store.as_ref(),
                &transport_resolver,
                message_id,
                now,
            )
            .await
            {
                Ok(status) if status == "queued" => {
                    let next = db
                        .query_one(
                            "SELECT next_attempt_at FROM outbound_jobs WHERE message_id = ?",
                            &[wasi_forge::db::SqlValue::from(message_id)],
                        )
                        .await
                        .ok()
                        .flatten()
                        .and_then(|row| row.opt_i64("next_attempt_at").ok().flatten())
                        .unwrap_or(now);
                    if enqueue_outbound_retry(&queues, message_id, next.saturating_sub(now))
                        .await
                        .is_ok()
                    {
                        msg.ack();
                    } else {
                        msg.retry();
                    }
                }
                Ok(_) => msg.ack(),
                Err(_) => msg.retry(),
            }
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload_str)
            && value.get("kind").and_then(serde_json::Value::as_str) == Some("webhook_retry")
        {
            let Some(delivery_id) = value.get("delivery_id").and_then(serde_json::Value::as_str)
            else {
                msg.ack();
                continue;
            };
            let now = (worker::Date::now().as_millis() / 1_000) as i64;
            let Some(row) = db.query_one(
                "SELECT next_attempt_at FROM webhook_deliveries WHERE id = ? AND status = 'pending'",
                &[wasi_forge::db::SqlValue::from(delivery_id)],
            ).await.ok().flatten() else {
                msg.ack();
                continue;
            };
            if row
                .opt_i64("next_attempt_at")
                .ok()
                .flatten()
                .is_some_and(|due| due > now)
            {
                msg.retry();
                continue;
            }
            let http = wasi_forge::http_client::WorkersHttpClient;
            match crate::webhooks::dispatch_delivery(
                db.as_ref(),
                &http,
                &secret_key,
                delivery_id,
                now,
            )
            .await
            {
                Ok(()) => {
                    if let Ok(Some(next)) = db.query_one(
                        "SELECT next_attempt_at FROM webhook_deliveries WHERE id = ? AND status = 'pending'",
                        &[wasi_forge::db::SqlValue::from(delivery_id)],
                    ).await {
                        let delay = next.opt_i64("next_attempt_at").ok().flatten()
                            .map(|due| due.saturating_sub(now).max(0)).unwrap_or(0);
                        let payload = serde_json::json!({
                            "kind":"webhook_retry",
                            "delivery_id":delivery_id,
                            "delaySeconds":delay
                        });
                        if let Ok(payload) = serde_json::to_vec(&payload)
                            && queues.enqueue("outbound", Bytes::from(payload), None).await.is_err()
                        {
                            msg.retry();
                            continue;
                        }
                    }
                    msg.ack();
                }
                Err(_) => msg.retry(),
            }
            continue;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(payload_str)
            && value.get("kind").and_then(serde_json::Value::as_str) == Some("import")
        {
            let Some(job_id) = value.get("job_id").and_then(serde_json::Value::as_str) else {
                msg.ack();
                continue;
            };
            match process_import_job_chunk(db.as_ref(), store.as_ref(), job_id, 200).await {
                Ok(report) if report.status == "processing" => {
                    let payload = serde_json::json!({ "kind": "import", "job_id": job_id });
                    match serde_json::to_vec(&payload) {
                        Ok(payload) => {
                            match queues.enqueue("outbound", Bytes::from(payload), None).await {
                                Ok(_) => msg.ack(),
                                Err(_) => msg.retry(),
                            }
                        }
                        Err(_) => msg.retry(),
                    }
                }
                Ok(_) => msg.ack(),
                Err(_) => msg.retry(),
            }
            continue;
        }
        let Ok(job) = serde_json::from_str::<InboundJob>(payload_str) else {
            msg.ack();
            continue;
        };
        let push_subject = worker_env_value(&env, "WASI_MAILER_VAPID_SUBJECT");
        let result = crate::inbound::process_inbound_job_with_resolver_and_secret_and_push(
            db.as_ref(),
            store.as_ref(),
            &job,
            Some(&transport_resolver),
            &secret_key,
            Some(provider_http.as_ref()),
            push_subject.as_deref(),
        )
        .await;
        if matches!(&result, Ok(QueueOutcome::Ack)) {
            let _ = crate::webhooks::enqueue_retries(
                db.as_ref(),
                &queues,
                (worker::Date::now().as_millis() / 1_000) as i64,
            )
            .await;
        }
        match result {
            Ok(QueueOutcome::Ack | QueueOutcome::DeadLetter { .. }) => msg.ack(),
            Ok(QueueOutcome::Retry { .. }) | Err(_) => msg.retry(),
        }
    }
    Ok(())
}

/// Shared scheduled work for the Workers cron bindings.
#[worker::event(scheduled)]
pub async fn scheduled(
    event: worker::ScheduledEvent,
    env: worker::Env,
    _ctx: worker::ScheduleContext,
) {
    if let Err(error) = scheduled_inner(event, env).await {
        worker::console_error!("scheduled event failed: {}", error);
    }
}

async fn scheduled_inner(event: worker::ScheduledEvent, env: worker::Env) -> worker::Result<()> {
    let db = Arc::new(D1Adapter::new(env.d1("DB")?));
    let store = configured_store(&env)?;
    let app_secret = worker_env_value(&env, "APP_SECRET");
    let secret_is_default = app_secret
        .as_deref()
        .is_none_or(|secret| secret.trim().is_empty());
    let secret_key = crate::secret_box::key_from_secret(app_secret.as_deref());
    let provider_http: Arc<dyn wasi_forge::http_client::HttpClient> =
        Arc::new(wasi_forge::http_client::WorkersHttpClient);
    let fallback: Arc<dyn MailTransport> =
        Arc::new(WorkersMailTransport(env.send_email("OUTBOUND_EMAIL")?));
    let resolver = Arc::new(DomainTransportResolver::with_runtime(
        Arc::clone(&db) as Arc<dyn Database>,
        fallback,
        Arc::clone(&provider_http),
        secret_key,
    ));
    if let Ok(binding) = env.send_email("EMAIL") {
        resolver
            .register("cloudflare", Arc::new(WorkersMailTransport(binding)))
            .map_err(|error| worker::Error::RustError(error.to_string()))?;
    }
    let state = AppState {
        db,
        store,
        queue: Arc::new(WorkersQueueRouter {
            inbound: env.queue("INBOUND_QUEUE")?,
            outbound: env.queue("OUTBOUND_QUEUE")?,
            agent: env.queue("AGENT_QUEUE")?,
        }),
        transport_resolver: resolver,
        provider_http,
        workers_ai: env.ai("AI").ok(),
        vapid_subject: worker_env_value(&env, "WASI_MAILER_VAPID_SUBJECT"),
        cloudflare_api_token: worker_env_value(&env, "CLOUDFLARE_API_TOKEN"),
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(WorkersClock),
        secure_cookies: true,
        secret_key,
        secret_is_default,
        relay_secret: None,
        allowed_origins: Vec::new(),
    };
    crate::scheduler::run_scheduled(&state, (event.schedule() / 1_000.0) as i64, &event.cron())
        .await
        .map_err(|error| worker::Error::RustError(error.to_string()))?;
    Ok(())
}
