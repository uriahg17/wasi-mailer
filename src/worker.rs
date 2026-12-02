//! Cloudflare Workers `fetch` entrypoint (`feature = "workers"`).

use std::sync::Arc;

use gol::db::d1::D1Adapter;
use gol::mail::MemoryMailTransport;
use gol::runtime::workers::handle_worker_request;
use gol::storage::r2::R2Store;

use crate::routes::{AppState, Clock, build_router};

struct WorkersClock;

impl Clock for WorkersClock {
    fn now_unix(&self) -> i64 {
        (worker::Date::now().as_millis() / 1_000) as i64
    }
}

/// Cloudflare Workers HTTP fetch handler for `mail-gol`.
#[worker::event(fetch)]
pub async fn fetch(
    req: worker::Request,
    env: worker::Env,
    _ctx: worker::Context,
) -> worker::Result<worker::Response> {
    let d1 = env.d1("DB")?;
    let bucket = env.bucket("BUCKET")?;
    let state = Arc::new(AppState {
        db: Arc::new(D1Adapter::new(d1)),
        store: Arc::new(R2Store::new(bucket)),
        mail_transport: Arc::new(MemoryMailTransport::new()),
        clock: Arc::new(WorkersClock),
        secure_cookies: true,
        allowed_origins: Vec::new(),
    });
    let router = build_router(state)
        .map_err(|e| worker::Error::RustError(format!("router build failed: {e}")))?;
    handle_worker_request(req, &router).await
}
