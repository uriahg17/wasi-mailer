#![allow(missing_docs)]
#![expect(
    clippy::expect_used,
    reason = "fresh-install test setup failures must be actionable"
)]

use bytes::Bytes;
use http::{Method, StatusCode};
use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::auth::password;
use wasi_forge::db::{Database, SqlValue, drop_all_tables};
use wasi_forge::seed::run_seeders;
use wasi_forge::testing::TestApp;
use wasi_mailer::seed::DemoSeeder;

#[path = "support/phase5.rs"]
mod support;

const TEST_ORIGIN: &str = "http://localhost:8787";

fn encode_form(fields: &[(&str, &str)]) -> Bytes {
    let encode = |value: &str| {
        value
            .bytes()
            .map(|byte| match byte {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    char::from(byte).to_string()
                }
                b' ' => "+".to_owned(),
                _ => format!("%{byte:02X}"),
            })
            .collect::<String>()
    };
    Bytes::from(
        fields
            .iter()
            .map(|(key, value)| format!("{}={}", encode(key), encode(value)))
            .collect::<Vec<_>>()
            .join("&"),
    )
}

async fn post_form(
    app: &TestApp,
    path: &str,
    fields: &[(&str, &str)],
    extra_headers: &[(&str, &str)],
) -> wasi_forge::response::Response {
    let mut headers = vec![("content-type", "application/x-www-form-urlencoded")];
    headers.extend_from_slice(extra_headers);
    app.request(Method::POST, path, &headers, encode_form(fields))
        .await
}

async fn create_admin(
    harness: &support::Harness,
    email: &str,
) -> (wasi_forge::response::Response, String) {
    let response = post_form(
        &harness.app,
        "/setup",
        &[
            ("display_name", "Primary Admin"),
            ("email", email),
            ("password", "primary-admin-password"),
        ],
        &[],
    )
    .await;
    let cookie =
        TestApp::extract_cookie(&response, DEFAULT_SESSION_COOKIE).expect("admin session cookie");
    (response, cookie)
}

async fn create_member_session(harness: &support::Harness) -> String {
    let member_id = password::generate_opaque_token("usr").expect("member id");
    let password_hash =
        password::hash_password("member-password", 4).expect("member password hash");
    harness
        .db
        .execute(
            "INSERT INTO users (id, email, display_name, password_hash, role, disabled, created_at, is_primary)
             VALUES (?, ?, ?, ?, 'member', FALSE, ?, FALSE)",
            &[
                SqlValue::from(member_id.as_str()),
                SqlValue::from("member@example.test"),
                SqlValue::from("Standard Member"),
                SqlValue::from(password_hash.as_str()),
                SqlValue::from(harness.state.clock.now_unix()),
            ],
        )
        .await
        .expect("insert member");
    let response = harness
        .app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({
                "email": "member@example.test",
                "password": "member-password"
            }),
            &[("origin", TEST_ORIGIN)],
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    TestApp::extract_cookie(&response, DEFAULT_SESSION_COOKIE).expect("member session cookie")
}

#[tokio::test]
async fn empty_install_redirects_public_entry_points_and_shows_system_checks() {
    let harness = support::setup_empty().await;
    for path in ["/", "/login", "/register"] {
        let response = harness.app.get(path, &[]).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{path}");
        assert_eq!(
            response
                .headers()
                .get(http::header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some("/setup"),
            "{path}"
        );
    }

    let response = harness.app.get("/setup", &[]).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = String::from_utf8_lossy(response.body());
    for check in [
        "Database connected",
        "SQLite answered a test query.",
        "Migrations up to date",
        "0 migrations pending",
        "Storage writable",
        "App secret configured",
        "Warning",
        "WASI_MAILER_APP_SECRET is unset or empty",
        "href=\"/setup/admin\"",
    ] {
        assert!(body.contains(check), "missing setup check: {check}");
    }
}

#[tokio::test]
async fn setup_errors_are_human_and_preserve_non_password_fields() {
    let harness = support::setup_empty().await;
    let response = post_form(
        &harness.app,
        "/setup",
        &[
            ("display_name", "Setup Owner"),
            ("email", "owner@example.test"),
            ("password", "short"),
        ],
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = String::from_utf8_lossy(response.body());
    assert!(body.contains("Password must be between 12 and 256 characters."));
    assert!(!body.contains("bad request:"));
    assert!(body.contains("value=\"Setup Owner\""));
    assert!(body.contains("value=\"owner@example.test\""));
    assert!(!body.contains("value=\"short\""));
}

#[tokio::test]
async fn prepare_applies_pending_migrations_only_before_admin_creation() {
    let harness = support::setup_empty().await;
    drop_all_tables(harness.db.as_ref())
        .await
        .expect("drop initial schema");

    let setup = harness.app.get("/setup", &[]).await;
    assert_eq!(setup.status(), StatusCode::OK);
    let body = String::from_utf8_lossy(setup.body());
    assert!(body.contains("Prepare database"));
    assert!(body.contains("pending."));
    assert!(body.contains("setup-continue\" disabled"));
    assert!(!body.contains("href=\"/setup/admin\""));
    let admin_step = harness.app.get("/setup/admin", &[]).await;
    assert_eq!(admin_step.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        admin_step
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/setup")
    );

    let prepared = harness
        .app
        .request(Method::POST, "/setup/prepare", &[], Bytes::new())
        .await;
    assert_eq!(prepared.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        prepared
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/setup")
    );
    let ready = harness.app.get("/setup", &[]).await;
    assert!(String::from_utf8_lossy(ready.body()).contains("0 migrations pending"));
}

#[tokio::test]
async fn setup_creates_primary_admin_session_and_redirects_to_domain_step() {
    let harness = support::setup_empty().await;
    let (response, session) = create_admin(&harness, "owner@example.test").await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        response
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/setup/domain")
    );

    let admin = harness
        .db
        .query_one(
            "SELECT id, role, is_primary FROM users WHERE email = 'owner@example.test'",
            &[],
        )
        .await
        .expect("query admin")
        .expect("admin exists");
    assert_eq!(admin.text("role").expect("admin role"), "admin");
    assert!(admin.bool("is_primary").expect("primary flag"));
    let mailbox_count = harness
        .db
        .query_one("SELECT COUNT(*) AS count FROM mailboxes", &[])
        .await
        .expect("query mailbox count")
        .expect("mailbox count");
    assert_eq!(mailbox_count.i64("count").expect("mailbox count value"), 0);

    let domain_step = harness
        .app
        .get("/setup/domain", &[("cookie", &session)])
        .await;
    assert_eq!(domain_step.status(), StatusCode::OK);
    let body = String::from_utf8_lossy(domain_step.body());
    assert!(body.contains("value=\"owner\""));
    assert!(body.contains("Mailbox address"));
    assert!(body.contains("@example.com"));
    assert!(body.contains("id=\"setup-domain-suffix\""));
    assert!(body.contains("/static/app.js"));
    assert!(body.contains("Providers and DNS can be configured later in Admin"));
}

#[tokio::test]
async fn setup_and_prepare_are_not_available_after_a_user_exists() {
    let harness = support::setup_empty().await;
    let _ = create_admin(&harness, "owner@example.test").await;

    let repeated_setup = post_form(
        &harness.app,
        "/setup",
        &[
            ("display_name", "Another Admin"),
            ("email", "another@example.test"),
            ("password", "another-admin-password"),
        ],
        &[],
    )
    .await;
    assert_eq!(repeated_setup.status(), StatusCode::NOT_FOUND);

    let prepare = harness
        .app
        .request(Method::POST, "/setup/prepare", &[], Bytes::new())
        .await;
    assert_eq!(prepare.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn domain_step_requires_admin_creates_full_access_mailbox_and_finishes() {
    let harness = support::setup_empty().await;
    let anonymous = harness.app.get("/setup/domain", &[]).await;
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);

    let (_setup_response, admin_session) = create_admin(&harness, "owner@example.test").await;
    let member_session = create_member_session(&harness).await;
    assert_eq!(
        harness
            .app
            .get("/setup/domain", &[("cookie", &member_session)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let denied_post = post_form(
        &harness.app,
        "/setup/domain",
        &[
            ("hostname", "example.test"),
            ("local_part", "owner"),
            ("display_name", "Owner Mailbox"),
        ],
        &[("cookie", &member_session), ("origin", TEST_ORIGIN)],
    )
    .await;
    assert_eq!(denied_post.status(), StatusCode::FORBIDDEN);

    let created = post_form(
        &harness.app,
        "/setup/domain",
        &[
            ("hostname", "example.test"),
            ("local_part", "owner"),
            ("display_name", "Owner Mailbox"),
        ],
        &[("cookie", &admin_session), ("origin", TEST_ORIGIN)],
    )
    .await;
    assert_eq!(created.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        created
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/inbox")
    );

    let domain = harness
        .db
        .query_one(
            "SELECT id, sending_provider, receiving_provider FROM domains WHERE name = 'example.test'",
            &[],
        )
        .await
        .expect("query created domain")
        .expect("domain exists");
    assert_eq!(
        domain.text("sending_provider").expect("sending provider"),
        "none"
    );
    assert_eq!(
        domain
            .text("receiving_provider")
            .expect("receiving provider"),
        "none"
    );
    let mailbox = harness
        .db
        .query_one(
            "SELECT id, address, display_name FROM mailboxes WHERE domain_id = ?",
            &[SqlValue::from(domain.text("id").expect("domain id"))],
        )
        .await
        .expect("query created mailbox")
        .expect("mailbox exists");
    assert_eq!(
        mailbox.text("address").expect("mailbox address"),
        "owner@example.test"
    );
    assert_eq!(
        mailbox.text("display_name").expect("mailbox display name"),
        "Owner Mailbox"
    );
    let membership = harness
        .db
        .query_one(
            "SELECT permission FROM mailbox_members WHERE mailbox_id = ?",
            &[SqlValue::from(mailbox.text("id").expect("mailbox id"))],
        )
        .await
        .expect("query mailbox membership")
        .expect("membership exists");
    assert_eq!(
        membership.text("permission").expect("permission"),
        "full_access"
    );
    let audit = harness
        .db
        .query_one(
            "SELECT id FROM audit_logs WHERE action = 'auth.setup.domain'",
            &[],
        )
        .await
        .expect("query setup audit")
        .expect("setup audit exists");
    assert!(!audit.text("id").expect("audit id").is_empty());

    let second_visit = harness
        .app
        .get("/setup/domain", &[("cookie", &admin_session)])
        .await;
    assert_eq!(second_visit.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        second_visit
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/inbox")
    );
}

#[tokio::test]
async fn demo_seeder_is_idempotent_for_user_message_and_mailbox_counts() {
    let harness = support::setup_empty().await;
    let seeder = DemoSeeder;
    run_seeders(
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &[&seeder],
    )
    .await
    .expect("first demo seed");
    let after_first = entity_counts(harness.db.as_ref()).await;
    run_seeders(
        harness.db.as_ref(),
        harness.state.store.as_ref(),
        &[&seeder],
    )
    .await
    .expect("second demo seed");
    let after_second = entity_counts(harness.db.as_ref()).await;
    assert_eq!(after_second, after_first);
}

async fn entity_counts(db: &dyn Database) -> (i64, i64, i64) {
    (
        entity_count(db, "users").await,
        entity_count(db, "messages").await,
        entity_count(db, "mailboxes").await,
    )
}

async fn entity_count(db: &dyn Database, table: &str) -> i64 {
    let query = format!("SELECT COUNT(*) AS count FROM {table}");
    db.query_one(&query, &[])
        .await
        .expect("query entity count")
        .expect("entity count row")
        .i64("count")
        .expect("entity count value")
}
