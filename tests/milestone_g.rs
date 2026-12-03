//! Milestone G tests: JMAP Core/Mail RPC + IDOR, RFC 6238 TOTP MFA + recovery codes, passkey flow.

#![allow(missing_docs)]

use std::sync::Arc;

use http::StatusCode;
use serde_json::Value;
use wasi_forge::auth::DEFAULT_SESSION_COOKIE;
use wasi_forge::db::run_migrations;
use wasi_forge::db::sqlite::SqliteDatabase;
use wasi_forge::mail::MemoryMailTransport;
use wasi_forge::rate_limit::MemoryRateLimiter;
use wasi_forge::realtime::MemoryEventBus;
use wasi_forge::storage::MemoryObjectStore;
use wasi_forge::testing::TestApp;
use wasi_mailer::mfa::{base32_decode, generate_totp};
use wasi_mailer::routes::{AppState, Clock, build_router};
use wasi_mailer::schema::MIGRATIONS;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL, DEMO_PASSWORD, seed_demo_data};

const FIXED_NOW: i64 = 1_764_720_000;

struct FixedClock(i64);
impl Clock for FixedClock {
    fn now_unix(&self) -> i64 {
        self.0
    }
}

async fn setup_app() -> TestApp {
    let db = Arc::new(
        SqliteDatabase::in_memory()
            .ok()
            .unwrap_or_else(|| unreachable!()),
    );
    let store = Arc::new(MemoryObjectStore::new());
    let _ = run_migrations(db.as_ref(), MIGRATIONS).await;
    let _ = seed_demo_data(db.as_ref(), store.as_ref()).await;

    let state = Arc::new(AppState {
        db,
        store,
        queue: Arc::new(wasi_forge::queue::MemoryQueue::new()),
        transport_resolver: Arc::new(MemoryMailTransport::new()),
        provider_http: Arc::new(wasi_forge::http_client::MemoryHttpClient::new()),
        vapid_subject: None,
        relay_secret: None,
        rate_limiter: Arc::new(MemoryRateLimiter::new()),
        events: Arc::new(MemoryEventBus::default()),
        clock: Arc::new(FixedClock(FIXED_NOW)),
        secure_cookies: false,
        secret_key: wasi_mailer::secret_box::key_from_secret(None),
        secret_is_default: true,
        allowed_origins: vec!["http://localhost:8787".to_owned()],
    });
    let router = build_router(state).ok().unwrap_or_default();
    TestApp::new(router)
}

async fn login(app: &TestApp, email: &str) -> String {
    let resp = app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({ "email": email, "password": DEMO_PASSWORD }),
            &[],
        )
        .await;
    TestApp::extract_cookie(&resp, DEFAULT_SESSION_COOKIE).unwrap_or_default()
}

#[tokio::test]
async fn jmap_session_and_mail_rpc_enforce_mailbox_scope() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let bob = login(&app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";

    // Session discovery
    let sess = app.get("/.well-known/jmap", &[("cookie", &alice)]).await;
    assert_eq!(sess.status(), StatusCode::OK);
    let sess_json: Value = serde_json::from_slice(sess.body()).unwrap_or_default();
    assert_eq!(sess_json["apiUrl"], "/api/jmap");

    // Alice queries and fetches her emails via JMAP
    let rpc = app
        .post_json(
            "/api/jmap",
            &serde_json::json!({
                "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
                "methodCalls": [
                    ["Mailbox/get", { "accountId": "mb_alice" }, "c1"],
                    ["Email/query", { "accountId": "mb_alice", "filter": { "inMailbox": "inbox" } }, "c2"],
                    ["Email/get", { "accountId": "mb_alice", "ids": ["msg_alice_1"] }, "c3"]
                ]
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(rpc.status(), StatusCode::OK);
    let rpc_json: Value = serde_json::from_slice(rpc.body()).unwrap_or_default();
    assert_eq!(rpc_json["methodResponses"][0][0], "Mailbox/get");
    // JMAP folder membership includes snoozed mail; only the UI Inbox view hides it.
    assert_eq!(rpc_json["methodResponses"][1][1]["total"], 2);
    assert_eq!(
        rpc_json["methodResponses"][2][1]["list"][0]["id"],
        "msg_alice_1"
    );

    // Bob tries to fetch Alice's msg_alice_1 via JMAP -> accountNotFound / notFound
    let bob_idor = app
        .post_json(
            "/api/jmap",
            &serde_json::json!({
                "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
                "methodCalls": [
                    ["Email/get", { "accountId": "mb_alice", "ids": ["msg_alice_1"] }, "b1"],
                    ["Email/get", { "accountId": "mb_bob", "ids": ["msg_alice_1"] }, "b2"]
                ]
            }),
            &[("cookie", &bob), ("origin", origin)],
        )
        .await;
    assert_eq!(bob_idor.status(), StatusCode::OK);
    let bob_json: Value = serde_json::from_slice(bob_idor.body()).unwrap_or_default();
    assert_eq!(bob_json["methodResponses"][0][0], "error");
    assert_eq!(bob_json["methodResponses"][0][1]["type"], "accountNotFound");
    assert_eq!(
        bob_json["methodResponses"][1][1]["list"],
        serde_json::json!([])
    );
    assert_eq!(
        bob_json["methodResponses"][1][1]["notFound"],
        serde_json::json!(["msg_alice_1"])
    );
}

#[tokio::test]
async fn totp_mfa_enrollment_recovery_codes_and_passkey_registration() {
    let app = setup_app().await;
    let alice = login(&app, DEMO_ALICE_EMAIL).await;
    let origin = "http://localhost:8787";

    // Enroll TOTP
    let enr = app
        .post_json(
            "/api/mfa/totp/enroll",
            &serde_json::json!({}),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(enr.status(), StatusCode::OK);
    let enr_json: Value = serde_json::from_slice(enr.body()).unwrap_or_default();
    let secret_b32 = enr_json["secret_b32"].as_str().unwrap_or("");
    let recovery_code = enr_json["recovery_codes"][0]
        .as_str()
        .unwrap_or("")
        .to_owned();
    assert!(!secret_b32.is_empty());
    assert!(!recovery_code.is_empty());

    // Wrong code rejected
    let bad = app
        .post_json(
            "/api/mfa/totp/verify",
            &serde_json::json!({ "code": "000000" }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);

    // Valid RFC 6238 code enables MFA
    let secret_bytes = base32_decode(secret_b32).unwrap_or_default();
    let valid_code = generate_totp(&secret_bytes, FIXED_NOW).unwrap_or_default();
    let ok = app
        .post_json(
            "/api/mfa/totp/verify",
            &serde_json::json!({ "code": valid_code }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(ok.status(), StatusCode::OK);

    // Single-use recovery code succeeds once, then fails on replay
    let rec1 = app
        .post_json(
            "/api/mfa/verify",
            &serde_json::json!({ "code": recovery_code }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(rec1.status(), StatusCode::OK);

    let rec2 = app
        .post_json(
            "/api/mfa/verify",
            &serde_json::json!({ "code": recovery_code }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(rec2.status(), StatusCode::UNAUTHORIZED);

    // Passkey challenge -> register -> list
    let ch = app
        .post_json(
            "/api/passkeys/challenge",
            &serde_json::json!({ "purpose": "register" }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(ch.status(), StatusCode::OK);
    let ch_json: Value = serde_json::from_slice(ch.body()).unwrap_or_default();
    let challenge = ch_json["challenge"].as_str().unwrap_or("");

    let reg = app
        .post_json(
            "/api/passkeys/register",
            &serde_json::json!({
                "challenge": challenge,
                "credential_id": "cred_yubi_1",
                "label": "YubiKey 5",
                "public_key_cose": "pQECAyYgASFYIGRlbW8="
            }),
            &[("cookie", &alice), ("origin", origin)],
        )
        .await;
    assert_eq!(reg.status(), StatusCode::CREATED);

    let list = app.get("/api/passkeys", &[("cookie", &alice)]).await;
    let list_json: Value = serde_json::from_slice(list.body()).unwrap_or_default();
    assert_eq!(list_json["credentials"].as_array().map(Vec::len), Some(1));
    assert_eq!(list_json["credentials"][0]["label"], "YubiKey 5");
}
