#![allow(missing_docs)]

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bytes::Bytes;
use http::{Method, StatusCode};
use p256::ecdsa::{SigningKey, signature::Signer};
use p256::pkcs8::EncodePublicKey;
use sha2::{Digest, Sha256};
use wasi_forge::db::{Database, SqlValue};
use wasi_forge::testing::TestApp;
use wasi_mailer::general::{load_general, save_general};
use wasi_mailer::mfa::{PasskeyAssertionInput, issue_passkey_challenge, verify_passkey_assertion};
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL};

#[path = "support/phase5.rs"]
mod support;

fn encoded_form(fields: &[(&str, &str)]) -> Bytes {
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
    app.request(Method::POST, path, &headers, encoded_form(fields))
        .await
}

#[expect(clippy::expect_used, reason = "test settings must be valid")]
async fn set_signup_mode(harness: &support::Harness, mode: &str) {
    let mut general = load_general(harness.db.as_ref())
        .await
        .expect("load general settings");
    general.signup_mode = mode.to_owned();
    save_general(harness.db.as_ref(), general, 1_764_690_000)
        .await
        .expect("save general settings");
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "auth flow fixtures need actionable failures"
)]
async fn signup_modes_and_first_login_onboarding() {
    let harness = support::setup().await;
    assert_eq!(
        harness.app.get("/register", &[]).await.status(),
        StatusCode::NOT_FOUND
    );
    set_signup_mode(&harness, "open").await;
    assert_eq!(
        harness.app.get("/register", &[]).await.status(),
        StatusCode::OK
    );

    let registration = post_form(
        &harness.app,
        "/register",
        &[
            ("display_name", "New Member"),
            ("email", "new-member@example.test"),
            ("password", "new-member-password"),
        ],
        &[],
    )
    .await;
    assert_eq!(registration.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        registration
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/login")
    );

    let login = harness
        .app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({
                "email": "new-member@example.test",
                "password": "new-member-password"
            }),
            &[],
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let login_json: serde_json::Value =
        serde_json::from_slice(login.body()).expect("login response JSON");
    assert_eq!(login_json["next_path"], "/onboarding");
    let cookie = TestApp::extract_cookie(&login, wasi_forge::auth::DEFAULT_SESSION_COOKIE)
        .expect("session cookie");
    assert_eq!(
        harness
            .app
            .get("/onboarding", &[("cookie", &cookie)])
            .await
            .status(),
        StatusCode::OK
    );
    let completed = post_form(
        &harness.app,
        "/onboarding",
        &[
            ("display_name", "New Member Updated"),
            ("time_zone", "America/Los_Angeles"),
            ("theme", "dark"),
        ],
        &[("cookie", &cookie), ("origin", "http://localhost:8787")],
    )
    .await;
    assert_eq!(completed.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        completed
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/inbox")
    );
    let user = harness
        .db
        .query_one(
            "SELECT id, display_name FROM users WHERE email = 'new-member@example.test'",
            &[],
        )
        .await
        .expect("query registered user")
        .expect("registered user exists");
    assert_eq!(
        user.text("display_name").expect("display name"),
        "New Member Updated"
    );
    let preferences =
        wasi_mailer::prefs::get_prefs(harness.db.as_ref(), &user.text("id").expect("user ID"))
            .await
            .expect("onboarding preferences");
    assert!(preferences.onboarding_complete);
    assert_eq!(
        preferences.time_zone.as_deref(),
        Some("America/Los_Angeles")
    );
    assert_eq!(preferences.theme, "dark");
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "invite flow fixtures need actionable failures"
)]
async fn invite_registration_is_single_use_and_expiry_checked() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    set_signup_mode(&harness, "invite").await;
    let invite = harness
        .app
        .post_json(
            "/api/admin/invites",
            &serde_json::json!({"email":"invitee@example.test","expires_in_days":7}),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(invite.status(), StatusCode::CREATED);
    let invite_json: serde_json::Value =
        serde_json::from_slice(invite.body()).expect("invite JSON");
    let token = invite_json["token"].as_str().expect("invite token");
    let invite_id = invite_json["id"].as_str().expect("invite ID");
    let token_hash = wasi_forge::auth::password::hash_token_sha256(token);
    let stored_hash = harness
        .db
        .query_one(
            "SELECT token_hash FROM invites WHERE id = ?",
            &[SqlValue::from(invite_id)],
        )
        .await
        .expect("invite token query")
        .expect("invite record")
        .text("token_hash")
        .expect("stored hash");
    assert_eq!(stored_hash, token_hash);
    assert_ne!(stored_hash, token);

    let registration = post_form(
        &harness.app,
        "/register",
        &[
            ("display_name", "Invited Member"),
            ("email", "invitee@example.test"),
            ("password", "invite-password-123"),
            ("invite_token", token),
        ],
        &[],
    )
    .await;
    assert_eq!(registration.status(), StatusCode::SEE_OTHER);
    let reused = post_form(
        &harness.app,
        "/register",
        &[
            ("display_name", "Second Member"),
            ("email", "second@example.test"),
            ("password", "second-password-123"),
            ("invite_token", token),
        ],
        &[],
    )
    .await;
    assert_eq!(reused.status(), StatusCode::BAD_REQUEST);

    let expired_invite = harness
        .app
        .post_json(
            "/api/admin/invites",
            &serde_json::json!({"expires_in_days":1}),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    let expired_json: serde_json::Value =
        serde_json::from_slice(expired_invite.body()).expect("expired invite JSON");
    let expired_token = expired_json["token"].as_str().expect("expired token");
    let expired_hash = wasi_forge::auth::password::hash_token_sha256(expired_token);
    harness
        .db
        .execute(
            "UPDATE invites SET expires_at = ? WHERE token_hash = ?",
            &[
                SqlValue::from(1_764_689_999_i64),
                SqlValue::from(expired_hash.as_str()),
            ],
        )
        .await
        .expect("expire invite");
    let expired = post_form(
        &harness.app,
        "/register",
        &[
            ("display_name", "Expired Member"),
            ("email", "expired@example.test"),
            ("password", "expired-password-123"),
            ("invite_token", expired_token),
        ],
        &[],
    )
    .await;
    assert_eq!(expired.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "invite management requires fixture and response assertions"
)]
async fn admin_can_list_and_revoke_pending_invites_without_exposing_tokens() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let member = support::login(&harness.app, DEMO_BOB_EMAIL).await;
    let origin = "http://localhost:8787";
    set_signup_mode(&harness, "invite").await;

    let created = harness
        .app
        .post_json(
            "/api/admin/invites",
            &serde_json::json!({"email":"revoked@example.test","expires_in_days":7}),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let created: serde_json::Value =
        serde_json::from_slice(created.body()).expect("created invite");
    let invite_id = created["id"].as_str().expect("invite ID");
    let token = created["token"].as_str().expect("invite token");

    let listed = harness
        .app
        .get("/api/admin/invites", &[("cookie", &admin)])
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed: serde_json::Value = serde_json::from_slice(listed.body()).expect("invite list");
    let invite = listed["invites"]
        .as_array()
        .and_then(|invites| invites.iter().find(|invite| invite["id"] == invite_id))
        .expect("pending invite listed");
    assert_eq!(invite["email"], "revoked@example.test");
    assert!(invite.get("token").is_none());
    assert!(invite.get("token_hash").is_none());

    let forbidden = harness
        .app
        .get("/api/admin/invites", &[("cookie", &member)])
        .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);
    let forbidden = harness
        .app
        .delete(
            &format!("/api/admin/invites/{invite_id}"),
            &[("cookie", &member), ("origin", origin)],
        )
        .await;
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    let revoked = harness
        .app
        .delete(
            &format!("/api/admin/invites/{invite_id}"),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(revoked.status(), StatusCode::NO_CONTENT);
    let redemption = post_form(
        &harness.app,
        "/register",
        &[
            ("display_name", "Revoked Member"),
            ("email", "revoked@example.test"),
            ("password", "revoked-password-123"),
            ("invite_token", token),
        ],
        &[],
    )
    .await;
    assert_eq!(redemption.status(), StatusCode::BAD_REQUEST);

    let repeated_revoke = harness
        .app
        .delete(
            &format!("/api/admin/invites/{invite_id}"),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(repeated_revoke.status(), StatusCode::NOT_FOUND);
    let unknown_revoke = harness
        .app
        .delete(
            "/api/admin/invites/unknown-invite",
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(unknown_revoke.status(), StatusCode::NOT_FOUND);

    let used_invite = harness
        .app
        .post_json(
            "/api/admin/invites",
            &serde_json::json!({"email":"used@example.test","expires_in_days":7}),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(used_invite.status(), StatusCode::CREATED);
    let used_invite: serde_json::Value =
        serde_json::from_slice(used_invite.body()).expect("used invite");
    let used_invite_id = used_invite["id"].as_str().expect("used invite ID");
    let used_token = used_invite["token"].as_str().expect("used invite token");
    let redeemed = post_form(
        &harness.app,
        "/register",
        &[
            ("display_name", "Used Member"),
            ("email", "used@example.test"),
            ("password", "used-password-123"),
            ("invite_token", used_token),
        ],
        &[],
    )
    .await;
    assert_eq!(redeemed.status(), StatusCode::SEE_OTHER);
    let used_revoke = harness
        .app
        .delete(
            &format!("/api/admin/invites/{used_invite_id}"),
            &[("cookie", &admin), ("origin", origin)],
        )
        .await;
    assert_eq!(used_revoke.status(), StatusCode::NOT_FOUND);

    let audit = harness
        .db
        .query(
            "SELECT id FROM audit_logs WHERE action = 'admin.invite.revoke'",
            &[],
        )
        .await
        .expect("invite revoke audit query");
    assert_eq!(audit.len(), 1, "only the successful revoke is audited");
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "setup flow fixtures need actionable failures"
)]
async fn first_run_setup_is_available_only_without_users() {
    let harness = support::setup().await;
    assert_eq!(
        harness.app.get("/setup", &[]).await.status(),
        StatusCode::NOT_FOUND
    );
    harness
        .db
        .execute("DELETE FROM users", &[])
        .await
        .expect("clear seeded users");
    assert_eq!(
        harness.app.get("/setup", &[]).await.status(),
        StatusCode::OK
    );
    let response = post_form(
        &harness.app,
        "/setup",
        &[
            ("display_name", "Primary Admin"),
            ("email", "admin@setup.test"),
            ("password", "primary-admin-password"),
        ],
        &[],
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        response
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/setup/domain")
    );
    let session = TestApp::extract_cookie(&response, wasi_forge::auth::DEFAULT_SESSION_COOKIE)
        .expect("first-run admin session");
    assert_eq!(
        harness
            .app
            .get("/setup/domain", &[("cookie", &session)])
            .await
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/inbox")
    );
    assert_eq!(
        harness.app.get("/setup", &[]).await.status(),
        StatusCode::NOT_FOUND
    );
    let admin = harness
        .db
        .query_one(
            "SELECT role, is_primary FROM users WHERE email = 'admin@setup.test'",
            &[],
        )
        .await
        .expect("query setup admin")
        .expect("setup admin");
    assert_eq!(admin.text("role").expect("role"), "admin");
    assert!(admin.bool("is_primary").expect("primary flag"));
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "reset flow fixtures need actionable failures"
)]
async fn password_reset_is_enumeration_safe_hashed_single_use_and_revokes_sessions() {
    let harness = support::setup().await;
    harness
        .db
        .execute(
            "UPDATE users SET reset_email = 'recovery@example.test' WHERE email = ?",
            &[SqlValue::from(DEMO_ALICE_EMAIL)],
        )
        .await
        .expect("set recovery email");
    let unknown = post_form(
        &harness.app,
        "/forgot-password",
        &[("email", "missing@example.test")],
        &[],
    )
    .await;
    let known = post_form(
        &harness.app,
        "/forgot-password",
        &[("email", DEMO_ALICE_EMAIL)],
        &[],
    )
    .await;
    assert_eq!(unknown.status(), known.status());
    assert_eq!(unknown.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        unknown.headers().get(http::header::LOCATION),
        known.headers().get(http::header::LOCATION)
    );

    let sent = harness.fallback.sent_messages().expect("sent reset email");
    assert_eq!(sent.len(), 1);
    let email = &sent[0];
    assert_eq!(email.envelope_to, ["recovery@example.test"]);
    let raw = std::str::from_utf8(&email.raw_mime).expect("reset email MIME");
    let token = raw
        .split_once("token=")
        .and_then(|(_, value)| value.split(['\r', '\n']).next())
        .expect("reset token in email");
    let token_hash = wasi_forge::auth::password::hash_token_sha256(token);
    let token_row = harness
        .db
        .query_one(
            "SELECT id, token_hash, created_at, expires_at FROM password_reset_tokens",
            &[],
        )
        .await
        .expect("reset token query")
        .expect("reset token record");
    assert_eq!(
        token_row.text("token_hash").expect("stored token hash"),
        token_hash
    );
    assert_ne!(
        token_row.text("token_hash").expect("stored token hash"),
        token
    );
    assert_eq!(
        token_row.i64("expires_at").expect("expires"),
        token_row.i64("created_at").expect("created") + 1800
    );

    let first_session = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let second_login = harness
        .app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({
                "email": DEMO_ALICE_EMAIL,
                "password": wasi_mailer::seed::DEMO_PASSWORD
            }),
            &[],
        )
        .await;
    let second_session =
        TestApp::extract_cookie(&second_login, wasi_forge::auth::DEFAULT_SESSION_COOKIE)
            .expect("second session");
    assert_eq!(
        harness
            .db
            .query_one(
                "SELECT COUNT(*) AS count FROM sessions WHERE user_id = 'usr_alice'",
                &[],
            )
            .await
            .expect("session count")
            .expect("session count row")
            .i64("count")
            .expect("session count value"),
        2
    );
    let reset = post_form(
        &harness.app,
        "/reset-password",
        &[
            ("token", token),
            ("password", "a-new-password-123"),
            ("confirm_password", "a-new-password-123"),
        ],
        &[],
    )
    .await;
    assert_eq!(reset.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        harness
            .db
            .query_one(
                "SELECT COUNT(*) AS count FROM sessions WHERE user_id = 'usr_alice'",
                &[],
            )
            .await
            .expect("session count after reset")
            .expect("session count row")
            .i64("count")
            .expect("session count value"),
        0
    );
    assert_eq!(
        harness
            .app
            .get("/api/auth/me", &[("cookie", &first_session)])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        harness
            .app
            .get("/api/auth/me", &[("cookie", &second_session)])
            .await
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        post_form(
            &harness.app,
            "/reset-password",
            &[
                ("token", token),
                ("password", "another-password-456"),
                ("confirm_password", "another-password-456"),
            ],
            &[],
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        harness
            .app
            .post_json(
                "/api/auth/login",
                &serde_json::json!({
                    "email": DEMO_ALICE_EMAIL,
                    "password": "a-new-password-123"
                }),
                &[],
            )
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "expiry fixtures need actionable failures"
)]
async fn password_reset_token_expiry_and_rate_limit_are_enforced() {
    let harness = support::setup().await;
    post_form(
        &harness.app,
        "/forgot-password",
        &[("email", DEMO_ALICE_EMAIL)],
        &[],
    )
    .await;
    let sent = harness.fallback.sent_messages().expect("sent reset email");
    let raw = std::str::from_utf8(&sent[0].raw_mime).expect("reset email MIME");
    let token = raw
        .split_once("token=")
        .and_then(|(_, value)| value.split(['\r', '\n']).next())
        .expect("reset token");
    let token_hash = wasi_forge::auth::password::hash_token_sha256(token);
    harness
        .db
        .execute(
            "UPDATE password_reset_tokens SET expires_at = ? WHERE token_hash = ?",
            &[
                SqlValue::from(1_764_689_999_i64),
                SqlValue::from(token_hash.as_str()),
            ],
        )
        .await
        .expect("expire reset token");
    assert_eq!(
        harness
            .app
            .get(&format!("/reset-password?token={token}"), &[])
            .await
            .status(),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_form(
            &harness.app,
            "/reset-password",
            &[
                ("token", token),
                ("password", "new-password-123"),
                ("confirm_password", "new-password-123"),
            ],
            &[],
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST
    );

    let limited = support::setup().await;
    for attempt in 0..6 {
        let response = post_form(
            &limited.app,
            "/forgot-password",
            &[("email", "unknown@example.test")],
            &[("x-real-ip", "203.0.113.10")],
        )
        .await;
        if attempt < 5 {
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
        } else {
            assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        }
    }
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "MFA challenge fixtures need actionable failures"
)]
async fn login_mfa_blocks_pre_factor_access_and_consumes_challenge() {
    let harness = support::setup().await;
    let secret = wasi_mailer::mfa::base32_encode(b"01234567890123456789");
    harness
        .db
        .execute(
            "INSERT INTO user_mfa (user_id, totp_secret_b32, enabled, created_at, verified_at)
             VALUES ('usr_alice', ?, 1, 1, 1)",
            &[SqlValue::from(secret.as_str())],
        )
        .await
        .expect("enable TOTP");
    let login = harness
        .app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({
                "email": DEMO_ALICE_EMAIL,
                "password": wasi_mailer::seed::DEMO_PASSWORD
            }),
            &[],
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    let login_json: serde_json::Value =
        serde_json::from_slice(login.body()).expect("login response JSON");
    assert_eq!(login_json["mfa_required"], true);
    let challenge = TestApp::extract_cookie(&login, "wasi_mailer_mfa_challenge")
        .expect("pre-MFA challenge cookie");
    assert!(TestApp::extract_cookie(&login, wasi_forge::auth::DEFAULT_SESSION_COOKIE).is_none());
    let pre_mfa_inbox = harness.app.get("/inbox", &[("cookie", &challenge)]).await;
    assert_eq!(pre_mfa_inbox.status(), StatusCode::FOUND);
    assert_eq!(
        pre_mfa_inbox
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok()),
        Some("/")
    );

    let secret_bytes = wasi_mailer::mfa::base32_decode(&secret).expect("decode TOTP secret");
    let code =
        wasi_mailer::mfa::generate_totp(&secret_bytes, 1_764_690_000).expect("current TOTP code");
    let verified = harness
        .app
        .post_json(
            "/api/auth/mfa/verify",
            &serde_json::json!({"code": code}),
            &[("cookie", &challenge), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(verified.status(), StatusCode::OK);
    assert!(TestApp::extract_cookie(&verified, wasi_forge::auth::DEFAULT_SESSION_COOKIE).is_some());
    let reused = harness
        .app
        .post_json(
            "/api/auth/mfa/verify",
            &serde_json::json!({
                "code": wasi_mailer::mfa::generate_totp(&secret_bytes, 1_764_690_000)
                    .expect("current TOTP code")
            }),
            &[("cookie", &challenge), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(reused.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "step-up fixtures need actionable failures"
)]
async fn step_up_guards_sensitive_routes_and_expires_after_ten_minutes() {
    let harness = support::setup().await;
    let cookie = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let origin = ("origin", "http://localhost:8787");
    let requests = [
        ("POST", "/api/settings/password"),
        ("POST", "/api/settings/api-keys"),
        ("POST", "/api/admin/api-keys"),
        ("POST", "/api/mfa/totp/disable"),
        ("PUT", "/api/admin/domains/dom_demo/providers"),
        ("POST", "/api/admin/backup/restore"),
        ("POST", "/api/admin/backups/restore"),
    ];
    for (method, path) in requests {
        let response = harness
            .app
            .request(
                Method::from_bytes(method.as_bytes()).expect("HTTP method"),
                path,
                &[("cookie", &cookie), origin],
                Bytes::from_static(b"{}"),
            )
            .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
        let body: serde_json::Value = serde_json::from_slice(response.body()).expect("error JSON");
        assert!(
            body["message"]
                .as_str()
                .is_some_and(|message| message.contains("step_up_required")),
            "{path}: {body}"
        );
    }

    let confirmed = harness
        .app
        .post_json(
            "/api/auth/step-up",
            &serde_json::json!({"password": wasi_mailer::seed::DEMO_PASSWORD}),
            &[("cookie", &cookie), origin],
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    let session_hash = wasi_forge::auth::password::hash_token_sha256(
        cookie
            .split_once('=')
            .map_or(cookie.as_str(), |(_, value)| value),
    );
    harness
        .db
        .execute(
            "UPDATE auth_step_ups SET expires_at = ? WHERE session_hash = ?",
            &[
                SqlValue::from(1_764_689_999_i64),
                SqlValue::from(session_hash.as_str()),
            ],
        )
        .await
        .expect("expire step-up");
    let expired = harness
        .app
        .post_json(
            "/api/settings/api-keys",
            &serde_json::json!({}),
            &[("cookie", &cookie), origin],
        )
        .await;
    assert_eq!(expired.status(), StatusCode::UNAUTHORIZED);
}

fn p256_assertion(
    signing_key: &SigningKey,
    challenge: &str,
    client_challenge: &str,
    origin: &str,
    rp_id: &str,
    flags: u8,
    sign_count: u32,
) -> PasskeyAssertionInput {
    let client_data = serde_json::json!({
        "type": "webauthn.get",
        "challenge": URL_SAFE_NO_PAD.encode(client_challenge.as_bytes()),
        "origin": origin
    })
    .to_string()
    .into_bytes();
    let mut authenticator_data = Vec::with_capacity(37);
    authenticator_data.extend_from_slice(&Sha256::digest(rp_id.as_bytes()));
    authenticator_data.push(flags);
    authenticator_data.extend_from_slice(&sign_count.to_be_bytes());
    let mut signed_data = authenticator_data.clone();
    signed_data.extend_from_slice(&Sha256::digest(&client_data));
    let signature: p256::ecdsa::Signature = signing_key.sign(&signed_data);
    PasskeyAssertionInput {
        challenge: challenge.to_owned(),
        credential_id: "cred_generated_p256".to_owned(),
        client_data_json: URL_SAFE_NO_PAD.encode(client_data),
        authenticator_data: URL_SAFE_NO_PAD.encode(authenticator_data),
        signature: URL_SAFE_NO_PAD.encode(signature.to_der().as_bytes()),
    }
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "generated WebAuthn assertions need actionable fixture failures"
)]
async fn generated_p256_assertions_cover_login_and_webauthn_security_checks() {
    let harness = support::setup().await;
    let now = 1_764_690_000;
    let signing_key = SigningKey::from_bytes((&[37_u8; 32]).into()).expect("valid P-256 key");
    let public_key = signing_key
        .verifying_key()
        .to_public_key_der()
        .expect("SPKI public key");
    harness
        .db
        .execute(
            "INSERT INTO passkey_credentials
             (credential_id, user_id, label, public_key_cose, sign_count, created_at)
             VALUES (?, ?, ?, ?, 0, ?)",
            &[
                SqlValue::from("cred_generated_p256"),
                SqlValue::from("usr_alice"),
                SqlValue::from("Generated P-256"),
                SqlValue::from(URL_SAFE_NO_PAD.encode(public_key.as_bytes())),
                SqlValue::from(now),
            ],
        )
        .await
        .expect("store generated public key");

    let challenge_response = harness
        .app
        .post_json(
            "/api/auth/passkey/challenge",
            &serde_json::json!({"email": DEMO_ALICE_EMAIL}),
            &[("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(challenge_response.status(), StatusCode::OK);
    let options: serde_json::Value =
        serde_json::from_slice(challenge_response.body()).expect("challenge options");
    assert_eq!(options["credentials"][0], "cred_generated_p256");
    let challenge = options["challenge"].as_str().expect("challenge token");
    let valid = p256_assertion(
        &signing_key,
        challenge,
        challenge,
        "http://localhost:8787",
        "localhost",
        0x05,
        1,
    );
    let login = harness
        .app
        .post_json(
            "/api/auth/passkey/verify",
            &valid,
            &[("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(login.status(), StatusCode::OK);
    assert!(TestApp::extract_cookie(&login, wasi_forge::auth::DEFAULT_SESSION_COOKIE).is_some());
    let replay = harness
        .app
        .post_json(
            "/api/auth/passkey/verify",
            &valid,
            &[("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(replay.status(), StatusCode::UNAUTHORIZED);

    harness
        .db
        .execute(
            "INSERT INTO user_mfa (user_id, totp_secret_b32, enabled, created_at, verified_at)
             VALUES (?, ?, 1, ?, ?)
             ON CONFLICT(user_id) DO UPDATE SET enabled = 1, verified_at = excluded.verified_at",
            &[
                SqlValue::from("usr_alice"),
                SqlValue::from("JBSWY3DPEHPK3PXP"),
                SqlValue::from(now),
                SqlValue::from(now),
            ],
        )
        .await
        .expect("enable MFA for passkey challenge");
    let password_login = harness
        .app
        .post_json(
            "/api/auth/login",
            &serde_json::json!({"email": DEMO_ALICE_EMAIL, "password": wasi_mailer::seed::DEMO_PASSWORD}),
            &[],
        )
        .await;
    assert_eq!(password_login.status(), StatusCode::OK);
    let mfa_cookie = TestApp::extract_cookie(&password_login, "wasi_mailer_mfa_challenge")
        .expect("pre-MFA cookie");
    let mfa_options_response = harness
        .app
        .post_json(
            "/api/auth/passkey/challenge",
            &serde_json::json!({}),
            &[("cookie", &mfa_cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(mfa_options_response.status(), StatusCode::OK);
    let mfa_options: serde_json::Value =
        serde_json::from_slice(mfa_options_response.body()).expect("MFA passkey options");
    let mfa_challenge = mfa_options["challenge"].as_str().expect("MFA challenge");
    let mfa_assertion = p256_assertion(
        &signing_key,
        mfa_challenge,
        mfa_challenge,
        "http://localhost:8787",
        "localhost",
        0x05,
        2,
    );
    let mfa_verified = harness
        .app
        .post_json(
            "/api/auth/passkey/verify",
            &mfa_assertion,
            &[("cookie", &mfa_cookie), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(mfa_verified.status(), StatusCode::OK);
    assert!(
        TestApp::extract_cookie(&mfa_verified, wasi_forge::auth::DEFAULT_SESSION_COOKIE).is_some()
    );

    for (client_challenge, origin, rp_id, flags, sign_count, expected_origin) in [
        (
            "wrong",
            "http://localhost:8787",
            "localhost",
            0x05,
            3,
            "http://localhost:8787",
        ),
        (
            "valid",
            "http://localhost:8787",
            "localhost",
            0x04,
            3,
            "http://localhost:8787",
        ),
        (
            "valid",
            "http://localhost:8787",
            "localhost",
            0x01,
            3,
            "http://localhost:8787",
        ),
        (
            "valid",
            "http://localhost:8787",
            "wrong.test",
            0x05,
            3,
            "http://localhost:8787",
        ),
        (
            "valid",
            "http://localhost:8787",
            "localhost",
            0x05,
            2,
            "http://localhost:8787",
        ),
        (
            "valid",
            "http://localhost:8787",
            "localhost",
            0x05,
            3,
            "http://wrong.test",
        ),
    ] {
        let next =
            issue_passkey_challenge(harness.db.as_ref(), "usr_alice", "login_assertion", now)
                .await
                .expect("issue assertion challenge");
        let assertion = p256_assertion(
            &signing_key,
            &next.challenge,
            if client_challenge == "valid" {
                &next.challenge
            } else {
                client_challenge
            },
            origin,
            rp_id,
            flags,
            sign_count,
        );
        assert!(
            verify_passkey_assertion(
                harness.db.as_ref(),
                &assertion,
                expected_origin,
                "localhost",
                now,
            )
            .await
            .is_err()
        );
    }
}
