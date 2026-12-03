#![allow(missing_docs)]
#![allow(dead_code)]

use std::sync::Arc;

use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::db::{Database, run_migrations};
use wasi_forge::http_client::{HttpClient, MemoryHttpClient};
use wasi_forge::mail::{MailTransport, MemoryMailTransport};
use wasi_forge::queue::MemoryQueue;
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::MemoryObjectStore;
use wasi_forge::testing::TestApp;
use wasi_mailer::providers::{DomainTransportResolver, MailTransportResolver};
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_PASSWORD, seed_demo_data};

pub struct FixedClock(pub i64);

impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        self.0
    }
}

pub struct Harness {
    pub app: TestApp,
    pub state: Arc<AppState>,
    pub db: Arc<SqliteDatabase>,
    pub http: Arc<MemoryHttpClient>,
    pub queue: Arc<MemoryQueue>,
    pub fallback: Arc<MemoryMailTransport>,
    pub resolver: Arc<DomainTransportResolver>,
    pub secret_key: [u8; 32],
    pub relay_secret: Vec<u8>,
}

#[expect(clippy::expect_used, reason = "test setup failures must be actionable")]
pub async fn setup() -> Harness {
    let harness = setup_empty().await;
    seed_demo_data(harness.db.as_ref(), harness.state.store.as_ref())
        .await
        .expect("demo seed");
    harness
}

#[expect(clippy::expect_used, reason = "test setup failures must be actionable")]
pub async fn setup_empty() -> Harness {
    let db = Arc::new(SqliteDatabase::in_memory().expect("database"));
    let store = Arc::new(MemoryObjectStore::new());
    let queue = Arc::new(MemoryQueue::new());
    let fallback = Arc::new(MemoryMailTransport::new());
    let http = Arc::new(MemoryHttpClient::new());
    let secret_key = wasi_mailer::secret_box::key_from_secret(Some("phase5-test-app-secret"));
    let relay_secret = b"phase5-test-relay-secret".to_vec();
    run_migrations(db.as_ref(), MIGRATIONS)
        .await
        .expect("migrations");
    let resolver = Arc::new(DomainTransportResolver::with_runtime(
        Arc::clone(&db) as Arc<dyn Database>,
        Arc::clone(&fallback) as Arc<dyn MailTransport>,
        Arc::clone(&http) as Arc<dyn HttpClient>,
        secret_key,
    ));
    let state = Arc::new(AppState {
        db: Arc::clone(&db) as Arc<dyn Database>,
        store,
        queue: Arc::clone(&queue) as Arc<dyn wasi_forge::queue::QueueProducer>,
        transport_resolver: Arc::clone(&resolver) as Arc<dyn MailTransportResolver>,
        provider_http: Arc::clone(&http) as Arc<dyn HttpClient>,
        vapid_subject: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock(1_764_690_000)),
        secure_cookies: false,
        secret_key,
        secret_is_default: true,
        relay_secret: Some(relay_secret.clone()),
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    let app = TestApp::new(build_router(Arc::clone(&state)).expect("router"));
    Harness {
        app,
        state,
        db,
        http,
        queue,
        fallback,
        resolver,
        secret_key,
        relay_secret,
    }
}

#[expect(
    clippy::expect_used,
    reason = "test login failure should identify fixture"
)]
pub async fn login(app: &TestApp, email: &str) -> String {
    let response = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({"email": email, "password": DEMO_PASSWORD}),
            &[],
        )
        .await;
    TestApp::extract_cookie(&response, DEFAULT_SESSION_COOKIE).expect("session cookie")
}

pub async fn step_up(app: &TestApp, cookie: &str) {
    let response = app
        .post_json(
            "/api/auth/step-up",
            &serde_json::json!({"password": DEMO_PASSWORD}),
            &[("cookie", cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(response.status(), http::StatusCode::OK);
}
