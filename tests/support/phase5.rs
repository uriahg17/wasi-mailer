#![allow(missing_docs)]
#![allow(dead_code)]

use std::sync::Arc;

use mailer::providers::{DomainTransportResolver, MailTransportResolver};
use mailer::routes::{AppState, Clock, build_router};
use mailer::schema::MIGRATIONS;
use mailer::seed::{DEMO_PASSWORD, seed_demo_data};
use rush::auth::DEFAULT_SESSION_COOKIE;
use rush::db::sqlite::SqliteDatabase;
use rush::db::{Database, run_migrations};
use rush::http_client::{HttpClient, MemoryHttpClient};
use rush::mail::{MailTransport, MemoryMailTransport};
use rush::queue::MemoryQueue;
use rush::rate_limit::MemoryRateLimiter;
use rush::realtime::MemoryEventBus;
use rush::storage::MemoryObjectStore;
use rush::testing::TestApp;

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
    let db = Arc::new(SqliteDatabase::in_memory().expect("database"));
    let store = Arc::new(MemoryObjectStore::new());
    let queue = Arc::new(MemoryQueue::new());
    let fallback = Arc::new(MemoryMailTransport::new());
    let http = Arc::new(MemoryHttpClient::new());
    let secret_key = mailer::secret_box::key_from_secret(Some("phase5-test-app-secret"));
    let relay_secret = b"phase5-test-relay-secret".to_vec();
    run_migrations(db.as_ref(), MIGRATIONS)
        .await
        .expect("migrations");
    seed_demo_data(db.as_ref(), store.as_ref())
        .await
        .expect("demo seed");
    let resolver = Arc::new(DomainTransportResolver::with_runtime(
        Arc::clone(&db) as Arc<dyn Database>,
        Arc::clone(&fallback) as Arc<dyn MailTransport>,
        Arc::clone(&http) as Arc<dyn HttpClient>,
        secret_key,
    ));
    let state = Arc::new(AppState {
        db: Arc::clone(&db) as Arc<dyn Database>,
        store,
        queue: Arc::clone(&queue) as Arc<dyn rush::queue::QueueProducer>,
        transport_resolver: Arc::clone(&resolver) as Arc<dyn MailTransportResolver>,
        provider_http: Arc::clone(&http) as Arc<dyn HttpClient>,
        vapid_subject: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock(1_764_690_000)),
        secure_cookies: false,
        secret_key,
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
