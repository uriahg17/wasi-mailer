//! Cloudflare Workers entrypoints (`fetch`, `email`, `queue`) under `feature = "workers"`.

use std::sync::Arc;

use bytes::Bytes;
use gol::db::d1::D1Adapter;
use gol::mail::MemoryMailTransport;
use gol::queue::{QueueOutcome, WorkersQueueProducer};
use gol::rate_limit::MemoryRateLimiter;
use gol::realtime::MemoryEventBus;
use gol::runtime::workers::handle_worker_request;
use gol::storage::r2::R2Store;
use worker::MessageExt;

use crate::inbound::{InboundJob, ingest_raw_email, process_inbound_job};
use crate::routes::{AppState, Clock, build_router};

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
    let bucket = env.bucket("BUCKET")?;
    let app_secret = env
        .secret("APP_SECRET")
        .ok()
        .map(|value| value.to_string())
        .or_else(|| env.var("APP_SECRET").ok().map(|value| value.to_string()));
    let state = Arc::new(AppState {
        db: Arc::new(D1Adapter::new(d1)),
        store: Arc::new(R2Store::new(bucket)),
        mail_transport: Arc::new(MemoryMailTransport::new()),
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(WorkersClock),
        secure_cookies: true,
        secret_key: crate::secret_box::key_from_secret(app_secret.as_deref()),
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
    let bucket = env.bucket("BUCKET")?;
    let queue = env.queue("INBOUND_QUEUE")?;
    let store = R2Store::new(bucket);
    let producer = WorkersQueueProducer::new(queue);

    let from = message.from();
    let to = message.to();
    let raw_bytes = worker::Response::from_body(worker::ResponseBody::Stream(message.raw()))?
        .bytes()
        .await?;
    let now = (worker::Date::now().as_millis() / 1_000) as i64;

    if let Err(err) =
        ingest_raw_email(&store, &producer, &from, &to, Bytes::from(raw_bytes), now).await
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
    let db = D1Adapter::new(env.d1("DB")?);
    let store = R2Store::new(env.bucket("BUCKET")?);

    for msg in batch.messages()? {
        let payload_str = msg
            .body()
            .get("payload")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let Ok(job) = serde_json::from_str::<InboundJob>(payload_str) else {
            msg.ack();
            continue;
        };
        match process_inbound_job(&db, &store, &job).await {
            Ok(QueueOutcome::Ack | QueueOutcome::DeadLetter { .. }) => msg.ack(),
            Ok(QueueOutcome::Retry { .. }) | Err(_) => msg.retry(),
        }
    }
    Ok(())
}
