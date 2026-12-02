//! Native local development server for `mail-gol` Milestone A.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use gol::db::run_migrations;
use gol::db::sqlite::SqliteDatabase;
use gol::mail::MemoryMailTransport;
use gol::rate_limit::MemoryRateLimiter;
use gol::realtime::MemoryEventBus;
use gol::storage::fs::FsObjectStore;
use mail_gol::routes::{AppState, SystemClock, build_router};
use mail_gol::schema::MIGRATIONS;
use mail_gol::seed::{seed_demo_data, seed_workspace_demo_data};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = std::env::var("MAIL_GOL_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(".mail-gol-data"));
    std::fs::create_dir_all(&data_dir)?;

    let db = Arc::new(SqliteDatabase::open(data_dir.join("mail-gol.db"))?);
    run_migrations(db.as_ref(), MIGRATIONS).await?;

    let addr: SocketAddr = std::env::var("MAIL_GOL_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_owned())
        .parse()?;
    let provider_http = mail_gol::webhooks::runtime_http_client()?;
    let store: Arc<dyn gol::storage::ObjectStore> =
        if let Some(config) = mail_gol::storage_s3::S3Config::from_env()? {
            Arc::new(mail_gol::storage_s3::S3Store::new(
                Arc::clone(&provider_http),
                config,
            ))
        } else {
            Arc::new(FsObjectStore::new(data_dir.join("objects"))?)
        };
    seed_demo_data(db.as_ref(), store.as_ref()).await?;
    seed_workspace_demo_data(db.as_ref(), store.as_ref()).await?;

    let secret_key =
        mail_gol::secret_box::key_from_secret(std::env::var("MAIL_GOL_APP_SECRET").ok().as_deref());
    let relay_secret = std::env::var("MAIL_GOL_RELAY_SECRET")
        .ok()
        .map(String::into_bytes);
    let transport_resolver = Arc::new(mail_gol::providers::DomainTransportResolver::with_runtime(
        Arc::clone(&db) as Arc<dyn gol::db::Database>,
        Arc::new(MemoryMailTransport::new()),
        Arc::clone(&provider_http),
        secret_key,
    ));

    let state = Arc::new(AppState {
        db: Arc::clone(&db) as Arc<dyn gol::db::Database>,
        store,
        queue: Arc::new(gol::queue::MemoryQueue::new()),
        transport_resolver,
        provider_http,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(SystemClock),
        secure_cookies: false,
        secret_key,
        relay_secret,
        allowed_origins: vec![format!("http://{addr}")],
    });
    let retry_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(10));
        loop {
            timer.tick().await;
            if let Ok(http) = mail_gol::webhooks::runtime_http_client() {
                let _ = mail_gol::webhooks::retry_due(
                    retry_state.db.as_ref(),
                    http.as_ref(),
                    &retry_state.secret_key,
                    retry_state.clock.now_unix(),
                )
                .await;
            }
        }
    });
    let outbound_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(10));
        loop {
            timer.tick().await;
            let _ = mail_gol::outbound::process_due_outbound_jobs(
                outbound_state.db.as_ref(),
                outbound_state.store.as_ref(),
                outbound_state.transport_resolver.as_ref(),
                outbound_state.clock.now_unix(),
                25,
            )
            .await;
        }
    });
    let backup_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut timer = tokio::time::interval(std::time::Duration::from_secs(86_400));
        loop {
            timer.tick().await;
            let _ = mail_gol::backup::run_scheduled_backup(
                backup_state.db.as_ref(),
                backup_state.store.as_ref(),
                backup_state.clock.now_unix(),
            )
            .await;
        }
    });
    if let Ok(address) = std::env::var("MAIL_GOL_SMTP_LISTEN") {
        let smtp_state = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(error) = mail_gol::smtp::listen(smtp_state, &address).await {
                eprintln!("SMTP listener stopped: {error}");
            }
        });
    }
    let router = Arc::new(build_router(state)?);
    eprintln!(
        "mail-gol listening on http://{addr} (demo login: alice@example.test / demo-password-123)"
    );
    gol::runtime::serve::serve(addr, router).await?;
    Ok(())
}
