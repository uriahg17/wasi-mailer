#![allow(missing_docs)]

use bytes::Bytes;
use http::StatusCode;
use wasi_forge::db::Database;
use wasi_forge::http_client::HttpResponse;
use wasi_mailer::seed::{DEMO_ALICE_EMAIL, DEMO_BOB_EMAIL};

#[path = "support/phase5.rs"]
mod support;

fn dns(status: u16, answers: serde_json::Value) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![("content-type".to_owned(), "application/dns-json".to_owned())],
        body: Bytes::from(serde_json::json!({"Status":status,"Answer":answers}).to_string()),
    }
}

#[tokio::test]
#[expect(
    clippy::expect_used,
    reason = "domain API fixtures need diagnostic failures"
)]
async fn domain_crud_dns_checks_audit_and_admin_guard() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let member = support::login(&harness.app, DEMO_BOB_EMAIL).await;
    assert_eq!(
        harness
            .app
            .get("/api/admin/domains", &[("cookie", &member)])
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    let created = harness
        .app
        .post_json(
            "/api/admin/domains",
            &serde_json::json!({"name":"mx-check.example.test","dns_mode":"manual"}),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let domain: serde_json::Value =
        serde_json::from_slice(created.body()).expect("created domain JSON");
    let id = domain["id"].as_str().expect("domain ID");
    assert_eq!(
        harness
            .app
            .post_json(
                &format!("/api/admin/domains/{id}/providers/confirm-mx"),
                &serde_json::json!({"receiving_provider":"ses","confirmed":false}),
                &[("cookie", &member), ("origin", "http://localhost:8787")],
            )
            .await
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        harness
            .db
            .query_one(
                "SELECT action FROM audit_logs WHERE action = 'admin.domain.create'",
                &[],
            )
            .await
            .expect("audit query")
            .expect("domain create audit")
            .text("action")
            .expect("audit action"),
        "admin.domain.create"
    );
    harness
        .http
        .push_response(dns(
            0,
            serde_json::json!([{"type":15,"data":"10 mx.external.example"}]),
        ))
        .expect("mock MX");
    for (status, answers) in [
        (
            0,
            serde_json::json!([{"type":16,"data":"v=spf1 include:mail.example ~all"}]),
        ),
        (3, serde_json::json!([])),
        (3, serde_json::json!([])),
        (3, serde_json::json!([])),
        (3, serde_json::json!([])),
    ] {
        harness
            .http
            .push_response(dns(status, answers))
            .expect("mock DNS record");
    }
    let checked = harness
        .app
        .get(
            &format!("/api/admin/domains/{id}/dns"),
            &[("cookie", &admin)],
        )
        .await;
    assert_eq!(checked.status(), StatusCode::OK);
    let dns_json: serde_json::Value =
        serde_json::from_slice(checked.body()).expect("DNS status JSON");
    assert_eq!(dns_json["mx_owner"], "external");
    assert_eq!(dns_json["records"].as_array().map(Vec::len), Some(5));
    let cached = harness
        .app
        .get(
            &format!("/api/admin/domains/{id}/dns"),
            &[("cookie", &admin)],
        )
        .await;
    assert_eq!(cached.status(), StatusCode::OK);
    assert!(
        harness
            .http
            .recorded_requests()
            .expect("mock requests")
            .iter()
            .take(6)
            .all(|request| request
                .url
                .starts_with("https://cloudflare-dns.com/dns-query"))
    );
    assert_eq!(
        harness
            .http
            .recorded_requests()
            .expect("mock requests")
            .len(),
        6
    );
    for _ in 0..6 {
        harness
            .http
            .push_response(dns(3, serde_json::json!([])))
            .expect("mock seeded domain DNS");
    }
    let listed = harness
        .app
        .get("/api/admin/domains", &[("cookie", &admin)])
        .await;
    assert_eq!(listed.status(), StatusCode::OK);
    let listed_json: serde_json::Value =
        serde_json::from_slice(listed.body()).expect("domain list JSON");
    let health = listed_json["domains"]
        .as_array()
        .expect("domain list")
        .iter()
        .find(|domain| domain["id"] == id)
        .expect("created domain in list");
    assert_eq!(health["dns_health"], "2/5");
    assert_eq!(health["dns_health_status"], "warn");
    let conflict = harness
        .app
        .post_json(
            &format!("/api/admin/domains/{id}/providers/confirm-mx"),
            &serde_json::json!({"receiving_provider":"ses","confirmed":false}),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(conflict.status(), StatusCode::CONFLICT);
    assert!(String::from_utf8_lossy(conflict.body()).contains("MX_CONFLICT:"));
    let confirmed = harness
        .app
        .post_json(
            &format!("/api/admin/domains/{id}/providers/confirm-mx"),
            &serde_json::json!({"receiving_provider":"ses","confirmed":true}),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(confirmed.status(), StatusCode::OK);
    support::step_up(&harness.app, &admin).await;
    let configured_providers = harness
        .app
        .put_json(
            &format!("/api/admin/domains/{id}/providers"),
            &serde_json::json!({
                "sending_provider":"smtp",
                "receiving_provider":"resend",
                "credentials":{
                    "smtp":{"host":"smtp.example.test","port":587,"tls":"starttls","username":"mail-user","password":"smtp-test-password"},
                    "resend":{"api_key":"re_test_secret","webhook_secret":"whsec_test_secret"}
                }
            }),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(configured_providers.status(), StatusCode::OK);
    let provider_json: serde_json::Value =
        serde_json::from_slice(configured_providers.body()).expect("provider settings JSON");
    assert_eq!(
        provider_json["credentials"]["resend"]["api_key"],
        "••••cret"
    );
    assert_eq!(provider_json["credentials"]["smtp"]["password"], "••••word");
    assert_eq!(provider_json["credentials"]["smtp"]["username"], "••••user");
    assert_eq!(
        provider_json["credentials"]["smtp"]["host"],
        "smtp.example.test"
    );
    assert_eq!(provider_json["credentials"]["smtp"]["port"], 587);
    assert_eq!(provider_json["credentials"]["smtp"]["tls"], "starttls");
    assert!(!String::from_utf8_lossy(configured_providers.body()).contains("re_test_secret"));
    let configured = harness
        .app
        .put_json(
            &format!("/api/admin/domains/{id}/providers"),
            &serde_json::json!({"sending_provider":"memory","receiving_provider":"none"}),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(configured.status(), StatusCode::OK);
    let sent = harness
        .app
        .post_json(
            &format!("/api/admin/domains/{id}/test-email"),
            &serde_json::json!({"to":"test@outside.example"}),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(sent.status(), StatusCode::OK);
    assert_eq!(
        harness
            .app
            .delete(
                &format!("/api/admin/domains/{id}"),
                &[("cookie", &admin), ("origin", "http://localhost:8787")],
            )
            .await
            .status(),
        StatusCode::OK
    );
}
