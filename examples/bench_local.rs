//! Reproducible local release benchmark suite for WASI Mailer (Milestones A–C).
//!
//! Run with: `cargo run --release --example bench_local`

#![allow(missing_docs)]

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::db::{Database, run_migrations};
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::queue::MemoryQueue;
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::{MemoryObjectStore, ObjectStore};
use wasi_forge::testing::TestApp;
use wasi_mailer::inbound::{InboundConsumer, ingest_raw_email};
use wasi_mailer::outbound::{SendInput, build_outbound_mime};
use wasi_mailer::providers::MailTransportResolver;
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::sanitize::sanitize_email_html;
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_PASSWORD, seed_demo_data};

struct FixedClock(i64);
impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        self.0
    }
}

fn summarize(name: &str, mut samples_us: Vec<u128>) {
    samples_us.sort_unstable();
    let n = samples_us.len();
    let p50 = samples_us[n / 2];
    let p95 = samples_us[(n * 95) / 100];
    let p99 = samples_us[(n * 99) / 100];
    let sum: u128 = samples_us.iter().sum();
    let mean = sum / (n as u128);
    println!("| {name:<34} | {n:>4} | {p50:>8} us | {p95:>8} us | {p99:>8} us | {mean:>8} us |");
}

#[tokio::main]
async fn main() {
    let db = Arc::new(
        SqliteDatabase::in_memory()
            .ok()
            .unwrap_or_else(|| unreachable!()),
    );
    let store = Arc::new(MemoryObjectStore::new());
    let transport = Arc::new(MemoryMailTransport::new());
    let _ = run_migrations(db.as_ref(), MIGRATIONS).await;
    let _ = seed_demo_data(db.as_ref(), store.as_ref()).await;

    let state = Arc::new(AppState {
        db: Arc::clone(&db) as Arc<dyn Database>,
        store: Arc::clone(&store) as Arc<dyn ObjectStore>,
        queue: Arc::new(wasi_forge::queue::MemoryQueue::new()),
        transport_resolver: Arc::clone(&transport) as Arc<dyn MailTransportResolver>,
        provider_http: Arc::new(wasi_forge::http_client::MemoryHttpClient::new()),
        vapid_subject: None,
        relay_secret: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock(1_764_680_000)),
        secure_cookies: false,
        secret_key: [0; 32],
        secret_is_default: false,
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    let router = build_router(state).ok().unwrap_or_default();
    let app = TestApp::new(router);

    let login_resp = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": DEMO_ALICE_EMAIL, "password": DEMO_PASSWORD }),
            &[],
        )
        .await;
    let cookie = TestApp::extract_cookie(&login_resp, DEFAULT_SESSION_COOKIE).unwrap_or_default();

    const WARMUP: usize = 20;
    const ITERS: usize = 200;

    println!(
        "| Benchmark                          |    N |       p50 |       p95 |       p99 |      mean |"
    );
    println!(
        "|------------------------------------|------|-----------|-----------|-----------|-----------|"
    );

    // 1. GET /health
    for _ in 0..WARMUP {
        let _ = app.get("/health", &[]).await;
    }
    let mut s = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t = Instant::now();
        let _ = app.get("/health", &[]).await;
        s.push(t.elapsed().as_micros());
    }
    summarize("GET /health", s);

    // 2. GET /api/folders (authenticated)
    for _ in 0..WARMUP {
        let _ = app.get("/api/folders", &[("cookie", &cookie)]).await;
    }
    let mut s = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t = Instant::now();
        let _ = app.get("/api/folders", &[("cookie", &cookie)]).await;
        s.push(t.elapsed().as_micros());
    }
    summarize("GET /api/folders", s);

    // 3. GET /api/messages?folder=inbox
    for _ in 0..WARMUP {
        let _ = app
            .get("/api/messages?folder=inbox", &[("cookie", &cookie)])
            .await;
    }
    let mut s = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t = Instant::now();
        let _ = app
            .get("/api/messages?folder=inbox", &[("cookie", &cookie)])
            .await;
        s.push(t.elapsed().as_micros());
    }
    summarize("GET /api/messages?folder=inbox", s);

    // 4. GET /api/messages/msg_alice_1 (detail + ammonia sanitize)
    for _ in 0..WARMUP {
        let _ = app
            .get("/api/messages/msg_alice_1", &[("cookie", &cookie)])
            .await;
    }
    let mut s = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t = Instant::now();
        let _ = app
            .get("/api/messages/msg_alice_1", &[("cookie", &cookie)])
            .await;
        s.push(t.elapsed().as_micros());
    }
    summarize("GET /api/messages/:id (+ammonia)", s);

    // 5. GET /inbox (SSR HTML shell)
    for _ in 0..WARMUP {
        let _ = app.get("/inbox", &[("cookie", &cookie)]).await;
    }
    let mut s = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t = Instant::now();
        let _ = app.get("/inbox", &[("cookie", &cookie)]).await;
        s.push(t.elapsed().as_micros());
    }
    summarize("GET /inbox (SSR HTML)", s);

    // 6. ammonia HTML sanitization (10 KiB untrusted HTML)
    let sample_html = "<div class='mail'><p>Hello <b>world</b></p><script>alert(1)</script><img src='https://track.test/p.gif'><a href='https://example.test'>link</a></div>".repeat(64);
    for _ in 0..WARMUP {
        let _ = sanitize_email_html(&sample_html, false);
    }
    let mut s = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t = Instant::now();
        let _ = sanitize_email_html(&sample_html, false);
        s.push(t.elapsed().as_micros());
    }
    summarize("ammonia sanitize (~10 KiB HTML)", s);

    // 7. mail-builder outbound MIME assembly
    let send_in = SendInput {
        mailbox_id: "mb_alice".to_owned(),
        to: vec!["bob@example.test".to_owned()],
        cc: vec!["team@example.test".to_owned()],
        bcc: vec!["secret@example.test".to_owned()],
        subject: "Re: Quarterly planning".to_owned(),
        body_text: "Plain text body for benchmark.".to_owned(),
        body_html: Some("<p>HTML <strong>body</strong> for benchmark.</p>".to_owned()),
        in_reply_to: Some("<m1@example.test>".to_owned()),
        references: Some("<m0@example.test> <m1@example.test>".to_owned()),
        draft_id: None,
        track_opens: None,
        follow_up_days: None,
        tracking_base_url: None,
        attachments: Vec::new(),
    };
    for _ in 0..WARMUP {
        let _ = build_outbound_mime(
            "Alice Chen",
            "alice@example.test",
            &send_in,
            "<bench@example.test>",
            Some("<m0@example.test> <m1@example.test>"),
        );
    }
    let mut s = Vec::with_capacity(ITERS);
    for _ in 0..ITERS {
        let t = Instant::now();
        let _ = build_outbound_mime(
            "Alice Chen",
            "alice@example.test",
            &send_in,
            "<bench@example.test>",
            Some("<m0@example.test> <m1@example.test>"),
        );
        s.push(t.elapsed().as_micros());
    }
    summarize("mail-builder MIME assembly", s);

    // 8. Inbound ingest + mail-parser + queue drain
    let consumer = InboundConsumer::new(
        Arc::clone(&db) as Arc<dyn Database>,
        Arc::clone(&store) as Arc<dyn ObjectStore>,
    );
    let queue = MemoryQueue::new();
    let mut s = Vec::with_capacity(100);
    for i in 0..100_u32 {
        let raw = format!(
            "From: Bench <bench@sender.test>\r\nTo: alice@example.test\r\nSubject: Bench {i}\r\nMessage-ID: <b-{i}@sender.test>\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Body {i}</p><script>x()</script>"
        );
        let t = Instant::now();
        let _ = ingest_raw_email(
            store.as_ref(),
            &queue,
            "bench@sender.test",
            "alice@example.test",
            Bytes::from(raw),
            1_764_680_000 + i64::from(i),
        )
        .await;
        let _ = queue.drain_with(&consumer, 3).await;
        s.push(t.elapsed().as_micros());
    }
    summarize("inbound ingest + parse + persist", s);
}
