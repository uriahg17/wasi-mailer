#![allow(missing_docs)]

use http::StatusCode;
use wasi_forge::testing::TestApp;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL};

#[path = "support/phase5.rs"]
mod support;

const MAIL_PAGES: &[&str] = &[
    "/",
    "/inbox",
    "/sent",
    "/drafts",
    "/scheduled",
    "/snoozed",
    "/starred",
    "/spam",
    "/trash",
    "/archived",
    "/folders/receipts",
    "/messages/msg_alice_1",
    "/compose",
    "/search",
    "/contacts",
    "/calendar",
    "/drive",
    "/settings",
    "/settings/account",
    "/settings/inbox",
    "/settings/security",
    "/settings/api-keys",
    "/settings/app-passwords",
    "/settings/rules",
    "/settings/mailboxes",
    "/settings/mailboxes/mb_alice",
    "/settings/import",
    "/settings/export",
];

const ADMIN_PAGES: &[&str] = &[
    "/admin",
    "/accounts",
    "/domains",
    "/mailboxes",
    "/mailboxes/mb_alice",
    "/routing",
    "/webhooks",
    "/spam-filter",
    "/backups",
    "/branding",
    "/activity",
    "/audit-logs",
    "/ai-usage",
    "/general",
    "/api-keys",
    "/agent",
    "/licenses",
];

async fn assert_page_200(app: &TestApp, path: &str, cookie: &str) {
    let mut response = app.get(path, &[("cookie", cookie)]).await;
    for _ in 0..4 {
        if !response.status().is_redirection() {
            break;
        }
        let Some(location) = response
            .headers()
            .get(http::header::LOCATION)
            .and_then(|value| value.to_str().ok())
        else {
            break;
        };
        response = app.get(location, &[("cookie", cookie)]).await;
    }
    assert_eq!(response.status(), StatusCode::OK, "{path}");
}

#[tokio::test]
async fn every_workspace_and_admin_page_is_reachable_by_admin() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    for path in MAIL_PAGES.iter().chain(ADMIN_PAGES) {
        assert_page_200(&harness.app, path, &admin).await;
    }
}

#[tokio::test]
async fn protected_pages_redirect_anonymous_visitors_to_login() {
    let harness = support::setup().await;
    for path in MAIL_PAGES.iter().chain(ADMIN_PAGES) {
        let response = harness.app.get(path, &[]).await;
        assert!(
            response.status().is_redirection(),
            "{path} returned {}",
            response.status()
        );
        assert_eq!(
            response
                .headers()
                .get(http::header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some("/login"),
            "{path}"
        );
    }
}

#[tokio::test]
async fn public_pages_do_not_require_a_session_and_admin_pages_forbid_members() {
    let harness = support::setup().await;
    for path in [
        "/login",
        "/register",
        "/setup",
        "/forgot-password",
        "/reset-password",
        "/book/not-a-user/not-an-event",
        "/s/not-a-share-token",
        "/t/not-a-tracking-token.gif",
        "/.well-known/jmap",
    ] {
        let response = harness.app.get(path, &[]).await;
        assert_ne!(
            response
                .headers()
                .get(http::header::LOCATION)
                .and_then(|value| value.to_str().ok()),
            Some("/login"),
            "{path}"
        );
    }
    let member = support::login(&harness.app, DEMO_BOB_EMAIL).await;
    for path in ADMIN_PAGES {
        let response = harness.app.get(path, &[("cookie", member.as_str())]).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
    }
}
