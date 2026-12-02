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
    let store = Arc::new(FsObjectStore::new(data_dir.join("objects"))?);

    run_migrations(db.as_ref(), MIGRATIONS).await?;
    seed_demo_data(db.as_ref(), store.as_ref()).await?;
    seed_workspace_demo_data(db.as_ref(), store.as_ref()).await?;

    let addr: SocketAddr = std::env::var("MAIL_GOL_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_owned())
        .parse()?;

    let state = Arc::new(AppState {
        db,
        store,
        queue: Arc::new(gol::queue::MemoryQueue::new()),
        mail_transport: Arc::new(MemoryMailTransport::new()),
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(SystemClock),
        secure_cookies: false,
        secret_key: mail_gol::secret_box::key_from_secret(
            std::env::var("MAIL_GOL_APP_SECRET").ok().as_deref(),
        ),
        allowed_origins: vec![format!("http://{addr}")],
    });
    let router = Arc::new(build_router(state)?);
    eprintln!(
        "mail-gol listening on http://{addr} (demo login: alice@example.test / demo-password-123)"
    );
    gol::runtime::serve::serve(addr, router).await?;
    Ok(())
}
