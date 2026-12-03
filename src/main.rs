//! Native local development server for WASI Mailer.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use bytes::Bytes;
use wasi_forge::db::run_migrations;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::error::Result as ForgeResult;
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::queue::{MemoryQueue, QueueConsumer, QueueMessage, QueueOutcome, QueueProducer};
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::{EventPublisher, MemoryEventBus};
use wasi_forge::storage::fs::FsObjectStore;
use wasi_mailer::routes::{AppState, Clock, SystemClock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{seed_demo_data, seed_workspace_demo_data};

struct NativeInboundQueueRouter {
    inbound: Arc<MemoryQueue>,
    agent: Arc<MemoryQueue>,
    other: Arc<MemoryQueue>,
}

#[async_trait::async_trait]
impl QueueProducer for NativeInboundQueueRouter {
    async fn enqueue(
        &self,
        queue_name: &str,
        payload: Bytes,
        idempotency_key: Option<&str>,
    ) -> ForgeResult<String> {
        let queue = match queue_name {
            wasi_mailer::inbound::INBOUND_QUEUE_NAME => &self.inbound,
            "agent" => &self.agent,
            _ => &self.other,
        };
        queue.enqueue(queue_name, payload, idempotency_key).await
    }
}

struct NativeAgentQueueConsumer {
    db: Arc<dyn wasi_forge::db::Database>,
    events: Arc<dyn EventPublisher>,
    provider_http: Arc<dyn wasi_forge::http_client::HttpClient>,
    secret_key: [u8; 32],
}

#[async_trait::async_trait]
impl QueueConsumer for NativeAgentQueueConsumer {
    async fn process(&self, message: &QueueMessage) -> ForgeResult<QueueOutcome> {
        let payload: serde_json::Value = serde_json::from_slice(&message.payload)
            .map_err(|error| wasi_forge::error::ForgeError::BadRequest(error.to_string()))?;
        let Some(job_id) = payload["job_id"].as_str() else {
            return Ok(QueueOutcome::DeadLetter {
                reason: "agent job payload omitted job_id".to_owned(),
            });
        };
        wasi_mailer::agent::process_queued_job(
            self.db.as_ref(),
            job_id,
            wasi_mailer::routes::SystemClock.now_unix(),
            Some(self.events.as_ref()),
            self.provider_http.as_ref(),
            &self.secret_key,
        )
        .await?;
        Ok(QueueOutcome::Ack)
    }
}

#[tokio::main]
async fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let data_dir = std::env::var("WASI_MAILER_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(".wasi-mailer-data"));
    std::fs::create_dir_all(&data_dir)?;

    let db = Arc::new(SqliteDatabase::open(data_dir.join("wasi-mailer.db"))?);
    run_migrations(db.as_ref(), MIGRATIONS).await?;

    let addr: SocketAddr = std::env::var("WASI_MAILER_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_owned())
        .parse()?;
    let provider_http = wasi_mailer::webhooks::runtime_http_client()?;
    let store: Arc<dyn wasi_forge::storage::ObjectStore> =
        if let Some(config) = wasi_mailer::storage_s3::S3Config::from_env()? {
            Arc::new(wasi_mailer::storage_s3::S3Store::new(
                Arc::clone(&provider_http),
                config,
            ))
        } else {
            Arc::new(FsObjectStore::new(data_dir.join("objects"))?)
        };
    seed_demo_data(db.as_ref(), store.as_ref()).await?;
    seed_workspace_demo_data(db.as_ref(), store.as_ref()).await?;

    let secret_key = wasi_mailer::secret_box::key_from_secret(
        std::env::var("WASI_MAILER_APP_SECRET").ok().as_deref(),
    );
    let relay_secret = std::env::var("WASI_MAILER_RELAY_SECRET")
        .ok()
        .map(String::into_bytes);
    let transport_resolver = Arc::new(
        wasi_mailer::providers::DomainTransportResolver::with_runtime(
            Arc::clone(&db) as Arc<dyn wasi_forge::db::Database>,
            Arc::new(MemoryMailTransport::new()),
            Arc::clone(&provider_http),
            secret_key,
        ),
    );
    let inbound_queue = Arc::new(MemoryQueue::new());
    let agent_queue = Arc::new(MemoryQueue::new());
    let other_queue = Arc::new(MemoryQueue::new());
    let vapid_subject = std::env::var("WASI_MAILER_VAPID_SUBJECT").ok();
    let inbound_consumer = Arc::new(wasi_mailer::inbound::InboundConsumer::with_push(
        Arc::clone(&db) as Arc<dyn wasi_forge::db::Database>,
        Arc::clone(&store),
        Arc::clone(&transport_resolver) as Arc<dyn wasi_mailer::providers::MailTransportResolver>,
        Arc::clone(&provider_http),
        secret_key,
        vapid_subject.clone(),
    ));
    let queue_drain = Arc::clone(&inbound_queue);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_millis(250));
        loop {
            timer.tick().await;
            if let Err(error) = queue_drain.drain_with(inbound_consumer.as_ref(), 3).await {
                eprintln!("native inbound queue processing failed: {error}");
            }
        }
    });
    let events = Arc::new(MemoryEventBus::default());
    let agent_consumer = NativeAgentQueueConsumer {
        db: Arc::clone(&db) as Arc<dyn wasi_forge::db::Database>,
        events: Arc::clone(&events) as Arc<dyn EventPublisher>,
        provider_http: Arc::clone(&provider_http),
        secret_key,
    };
    let agent_queue_drain = Arc::clone(&agent_queue);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_millis(250));
        loop {
            timer.tick().await;
            if let Err(error) = agent_queue_drain.drain_with(&agent_consumer, 3).await {
                eprintln!("native agent queue processing failed: {error}");
            }
        }
    });

    let state = Arc::new(AppState {
        db: Arc::clone(&db) as Arc<dyn wasi_forge::db::Database>,
        store,
        queue: Arc::new(NativeInboundQueueRouter {
            inbound: inbound_queue,
            agent: agent_queue,
            other: other_queue,
        }),
        transport_resolver,
        provider_http,
        vapid_subject,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events,
        clock: Arc::new(SystemClock),
        secure_cookies: false,
        secret_key,
        relay_secret,
        allowed_origins: allowed_origins(&addr.to_string()),
    });
    let scheduled_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(60));
        loop {
            timer.tick().await;
            let now = scheduled_state.clock.now_unix();
            if now.div_euclid(60).rem_euclid(5) == 0
                && let Err(error) =
                    wasi_mailer::scheduler::run_scheduled(&scheduled_state, now, "*/5 * * * *")
                        .await
            {
                eprintln!("five-minute scheduled work failed: {error}");
            }
            if now.div_euclid(60).rem_euclid(1_440) == 180
                && let Err(error) =
                    wasi_mailer::scheduler::run_scheduled(&scheduled_state, now, "0 3 * * *").await
            {
                eprintln!("daily scheduled work failed: {error}");
            }
        }
    });
    if let Ok(address) = std::env::var("WASI_MAILER_SMTP_LISTEN") {
        let smtp_state = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(error) = wasi_mailer::smtp::listen(smtp_state, &address).await {
                eprintln!("SMTP listener stopped: {error}");
            }
        });
    }
    let router = Arc::new(build_router(state)?);
    eprintln!(
        "WASI Mailer listening on http://{addr} (demo login: alice@example.test / demo-password-123)"
    );
    wasi_forge::runtime::serve::serve(addr, router).await?;
    Ok(())
}

/// Origins trusted for cookie-authenticated writes: the bind address (and
/// `localhost` for loopback binds, which local proxies send), `APP_URL` and
/// comma-separated `WASI_MAILER_ALLOWED_ORIGINS`.
fn allowed_origins(addr: &str) -> Vec<String> {
    let mut origins = vec![format!("http://{addr}")];
    if let Some(port) = addr.strip_prefix("127.0.0.1:") {
        origins.push(format!("http://localhost:{port}"));
    }
    let configured = std::env::var("WASI_MAILER_ALLOWED_ORIGINS").unwrap_or_default();
    let app_url = std::env::var("APP_URL").unwrap_or_default();
    for raw in configured
        .split(',')
        .chain(std::iter::once(app_url.as_str()))
    {
        let origin = raw.trim().trim_end_matches('/');
        if !origin.is_empty() && !origins.iter().any(|o| o == origin) {
            origins.push(origin.to_owned());
        }
    }
    origins
}
