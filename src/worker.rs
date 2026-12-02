//! Cloudflare Workers entrypoints (`fetch`, `email`, `queue`) under `feature = "workers"`.

use std::sync::Arc;

use bytes::Bytes;
use gol::db::Database;
use gol::db::d1::D1Adapter;
use gol::error::{GolError, Result};
use gol::mail::{MailTransport, OutboundEmail, SendReceipt};
use gol::queue::{QueueOutcome, QueueProducer, WorkersQueueProducer};
use gol::rate_limit::MemoryRateLimiter;
use gol::realtime::MemoryEventBus;
use gol::runtime::workers::handle_worker_request;
use gol::storage::{ObjectStore, r2::R2Store};
use worker::MessageExt;

use crate::import::process_import_job_chunk;
use crate::inbound::{InboundJob, ingest_raw_email, process_inbound_job_with_resolver_and_secret};
use crate::outbound::process_outbound_job;
use crate::providers::DomainTransportResolver;
use crate::routes::{AppState, Clock, build_router};
use crate::storage_s3::{S3Config, S3Store};

fn worker_env_value(env: &worker::Env, name: &str) -> Option<String> {
    env.secret(name)
        .ok()
        .map(|value| value.to_string())
        .or_else(|| env.var(name).ok().map(|value| value.to_string()))
}

fn configured_store(env: &worker::Env) -> worker::Result<Arc<dyn ObjectStore>> {
    let storage = worker_env_value(env, "MAIL_GOL_STORAGE").unwrap_or_default();
    if storage.is_empty() || storage.eq_ignore_ascii_case("r2") {
        return Ok(Arc::new(R2Store::new(env.bucket("BUCKET")?)));
    }
    if !storage.eq_ignore_ascii_case("s3") {
        return Err(worker::Error::RustError(
            "MAIL_GOL_STORAGE must be `r2` or `s3`".to_owned(),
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
    let http: Arc<dyn gol::http_client::HttpClient> = Arc::new(gol::http_client::WorkersHttpClient);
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
                    GolError::Internal(format!("create worker email failed: {error:?}"))
                })?;
            let receipt = self.0.send(&message).await.map_err(|error| {
                GolError::Internal(format!("send worker email failed: {error:?}"))
            })?;
            provider_message_id = Some(receipt.message_id());
        }
        let Some(provider_message_id) = provider_message_id else {
            return Err(GolError::BadRequest(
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

/// Cloudflare Workers HTTP `fetch` handler for `mail-gol`.
#[worker::event(fetch)]
pub async fn fetch(
    req: worker::Request,
    env: worker::Env,
    _ctx: worker::Context,
) -> worker::Result<worker::Response> {
    let d1 = env.d1("DB")?;
    let store = configured_store(&env)?;
    let app_secret = env
        .secret("APP_SECRET")
        .ok()
        .map(|value| value.to_string())
        .or_else(|| env.var("APP_SECRET").ok().map(|value| value.to_string()));
    let mail_transport = Arc::new(WorkersMailTransport(env.send_email("OUTBOUND_EMAIL")?));
    let queue = Arc::new(WorkersQueueProducer::new(env.queue("INBOUND_QUEUE")?));
    let db = Arc::new(D1Adapter::new(d1));
    let provider_http: Arc<dyn gol::http_client::HttpClient> =
        Arc::new(gol::http_client::WorkersHttpClient);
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
    let state = Arc::new(AppState {
        db,
        store,
        queue,
        transport_resolver,
        provider_http,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(WorkersClock),
        secure_cookies: true,
        secret_key,
        relay_secret,
        allowed_origins: Vec::new(),
    });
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
    let queue = env.queue("INBOUND_QUEUE")?;
    let store = configured_store(&env)?;
    let producer = WorkersQueueProducer::new(queue);

    let from = message.from();
    let to = message.to();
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

/// Cloudflare Queues `queue` consumer for `INBOUND_QUEUE`.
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
    let import_queue = WorkersQueueProducer::new(env.queue("INBOUND_QUEUE")?);
    let app_secret = env
        .secret("APP_SECRET")
        .ok()
        .map(|value| value.to_string())
        .or_else(|| env.var("APP_SECRET").ok().map(|value| value.to_string()));
    let secret_key = crate::secret_box::key_from_secret(app_secret.as_deref());
    let provider_http: Arc<dyn gol::http_client::HttpClient> =
        Arc::new(gol::http_client::WorkersHttpClient);
    let transport_resolver = DomainTransportResolver::with_runtime(
        Arc::clone(&db) as Arc<dyn Database>,
        mail_transport,
        provider_http,
        secret_key,
    );
    if let Ok(binding) = env.send_email("EMAIL") {
        transport_resolver
            .register("cloudflare", Arc::new(WorkersMailTransport(binding)))
            .map_err(|error| worker::Error::RustError(error.to_string()))?;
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
                    &[gol::db::SqlValue::from(message_id)],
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
                msg.retry();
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
                Ok(status) if status == "queued" => msg.retry(),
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
                &[gol::db::SqlValue::from(delivery_id)],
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
            let http = gol::http_client::WorkersHttpClient;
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
                        &[gol::db::SqlValue::from(delivery_id)],
                    ).await {
                        let delay = next.opt_i64("next_attempt_at").ok().flatten()
                            .map(|due| due.saturating_sub(now).max(0)).unwrap_or(0);
                        let payload = serde_json::json!({
                            "kind":"webhook_retry",
                            "delivery_id":delivery_id,
                            "delaySeconds":delay
                        });
                        if let Ok(payload) = serde_json::to_vec(&payload)
                            && import_queue.enqueue("inbound", Bytes::from(payload), None).await.is_err()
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
                        Ok(payload) => match import_queue
                            .enqueue("inbound", Bytes::from(payload), None)
                            .await
                        {
                            Ok(_) => msg.ack(),
                            Err(_) => msg.retry(),
                        },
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
        let result = process_inbound_job_with_resolver_and_secret(
            db.as_ref(),
            store.as_ref(),
            &job,
            Some(&transport_resolver),
            &secret_key,
        )
        .await;
        if matches!(&result, Ok(QueueOutcome::Ack)) {
            let _ = crate::webhooks::enqueue_retries(
                db.as_ref(),
                &import_queue,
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
