#![allow(missing_docs)]

use bytes::Bytes;
use http::{Method, StatusCode};
use wasi_forge::db::Database;
use wasi_forge::http_client::HttpResponse;
use wasi_mailer::seed::DEMO_ALICE_EMAIL;

#[path = "support/phase5.rs"]
mod support;

fn response(value: serde_json::Value) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: Bytes::from(value.to_string()),
    }
}

fn cloudflare_zone(name: &str) -> HttpResponse {
    response(serde_json::json!({
        "success":true,
        "result":[{"id":"zone_phase6","name":name,"status":"active"}]
    }))
}

fn routing_rules(rules: serde_json::Value) -> HttpResponse {
    response(serde_json::json!({"success":true,"result":rules}))
}

fn routing_rule(id: &str, address: &str) -> serde_json::Value {
    serde_json::json!({
        "id":id,
        "name":format!("WASI Mailer {address}"),
        "enabled":true,
        "matchers":[{"type":"literal","field":"to","value":address}],
        "actions":[{"type":"worker","value":"wasi-mailer"}]
    })
}

fn dns_empty() -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![("content-type".to_owned(), "application/dns-json".to_owned())],
        body: Bytes::from_static(br#"{"Status":3,"Answer":[]}"#),
    }
}

#[tokio::test]
#[expect(clippy::expect_used, reason = "HTTP integration fixture diagnostics")]
async fn cloudflare_domain_status_dns_preview_apply_and_enable_use_mock_http() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    support::step_up(&harness.app, &admin).await;
    let headers = [
        ("cookie", admin.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    let created = harness
        .app
        .post_json(
            "/api/admin/domains",
            &serde_json::json!({"name":"phase6.example.test","dns_mode":"manual"}),
            &headers,
        )
        .await;
    assert_eq!(created.status(), StatusCode::OK);
    let domain: serde_json::Value = serde_json::from_slice(created.body()).expect("domain JSON");
    let id = domain["id"].as_str().expect("domain id");
    harness
        .http
        .push_response(response(serde_json::json!({"success":true})))
        .expect("mock token validation");
    let saved = harness
        .app
        .put_json(
            &format!("/api/admin/domains/{id}/providers"),
            &serde_json::json!({
                "sending_provider":"memory",
                "receiving_provider":"cloudflare",
                "credentials":{"cloudflare":{"account_id":"acct_test","api_token":"token-test-never-real"}}
            }),
            &headers,
        )
        .await;
    assert_eq!(saved.status(), StatusCode::OK);

    harness
        .http
        .push_response(cloudflare_zone("phase6.example.test"))
        .expect("mock zone");
    harness
        .http
        .push_response(response(serde_json::json!({
            "success":true,"result":{"enabled":false,"status":"disabled"}
        })))
        .expect("mock routing status");
    let status = harness
        .app
        .get(
            &format!("/api/admin/domains/{id}/cloudflare/status"),
            &[("cookie", admin.as_str())],
        )
        .await;
    assert_eq!(status.status(), StatusCode::OK);
    let status_json: serde_json::Value =
        serde_json::from_slice(status.body()).expect("Cloudflare status JSON");
    assert_eq!(status_json["zone"]["id"], "zone_phase6");
    assert_eq!(status_json["email_routing"]["enabled"], false);

    let unconfirmed = harness
        .app
        .post_json(
            &format!("/api/admin/domains/{id}/cloudflare/apply-dns"),
            &serde_json::json!({"confirm":false}),
            &headers,
        )
        .await;
    assert_eq!(unconfirmed.status(), StatusCode::BAD_REQUEST);

    harness
        .http
        .push_response(cloudflare_zone("phase6.example.test"))
        .expect("mock preview zone");
    for _ in 0..6 {
        harness
            .http
            .push_response(dns_empty())
            .expect("mock public DNS answer");
    }
    harness
        .http
        .push_response(response(serde_json::json!({"success":true,"result":[]})))
        .expect("mock Cloudflare DNS records");
    let preview = harness
        .app
        .post_json(
            &format!("/api/admin/domains/{id}/cloudflare/dns-preview"),
            &serde_json::json!({}),
            &headers,
        )
        .await;
    assert_eq!(preview.status(), StatusCode::OK);
    let preview_json: serde_json::Value =
        serde_json::from_slice(preview.body()).expect("DNS plan JSON");
    assert!(
        preview_json["changes"]
            .as_array()
            .is_some_and(|changes| !changes.is_empty())
    );

    harness
        .http
        .push_response(cloudflare_zone("phase6.example.test"))
        .expect("mock apply zone");
    harness
        .http
        .push_response(response(serde_json::json!({"success":true,"result":[]})))
        .expect("mock apply DNS listing");
    for _ in preview_json["changes"].as_array().expect("DNS changes") {
        harness
            .http
            .push_response(response(serde_json::json!({
                "success":true,
                "result":{"id":"created_record","type":"TXT","name":"phase6.example.test","content":"record","ttl":1,"proxied":false}
            })))
            .expect("mock DNS create");
    }
    let applied = harness
        .app
        .post_json(
            &format!("/api/admin/domains/{id}/cloudflare/apply-dns"),
            &serde_json::json!({"confirm":true}),
            &headers,
        )
        .await;
    assert_eq!(applied.status(), StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(applied.body()).expect("apply response")["applied"],
        preview_json["changes"]
            .as_array()
            .expect("DNS changes")
            .len()
    );

    harness
        .http
        .push_response(cloudflare_zone("phase6.example.test"))
        .expect("mock enable zone");
    harness
        .http
        .push_response(response(serde_json::json!({"success":true,"result":{}})))
        .expect("mock Email Routing enable");
    let enabled = harness
        .app
        .post_json(
            &format!("/api/admin/domains/{id}/cloudflare/email-routing/enable"),
            &serde_json::json!({}),
            &headers,
        )
        .await;
    assert_eq!(enabled.status(), StatusCode::OK);

    let calls = harness.http.recorded_requests().expect("mocked requests");
    assert!(calls.iter().all(|request| {
        request
            .headers
            .iter()
            .any(|(name, value)| name == "authorization" && value == "Bearer token-test-never-real")
            || request.url.starts_with("https://cloudflare-dns.com/")
    }));
    assert!(
        harness
            .db
            .query_one(
                "SELECT action FROM audit_logs WHERE action = 'admin.domain.cloudflare_dns.apply'",
                &[],
            )
            .await
            .expect("audit query")
            .is_some()
    );
}

#[tokio::test]
#[expect(clippy::expect_used, reason = "HTTP integration fixture diagnostics")]
async fn cloudflare_control_plane_rejects_non_cloudflare_receiving_domains_without_http() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    let created = harness
        .app
        .post_json(
            "/api/admin/domains",
            &serde_json::json!({"name":"not-cloudflare.example.test","dns_mode":"manual"}),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    let domain: serde_json::Value = serde_json::from_slice(created.body()).expect("domain JSON");
    let status = harness
        .app
        .get(
            &format!(
                "/api/admin/domains/{}/cloudflare/status",
                domain["id"].as_str().expect("domain id")
            ),
            &[("cookie", &admin)],
        )
        .await;
    assert_eq!(status.status(), StatusCode::BAD_REQUEST);
    let mailbox = harness
        .app
        .post_json(
            "/api/admin/mailboxes",
            &serde_json::json!({
                "local_part":"no-cloudflare-sync",
                "domain_id":domain["id"].as_str().expect("domain id"),
                "owner_id":"usr_alice",
                "display_name":"No Cloudflare Sync"
            }),
            &[("cookie", &admin), ("origin", "http://localhost:8787")],
        )
        .await;
    assert_eq!(mailbox.status(), StatusCode::CREATED);
    assert!(
        harness
            .http
            .recorded_requests()
            .expect("mock requests")
            .is_empty()
    );
}

#[tokio::test]
#[expect(clippy::expect_used, reason = "mailbox routing mock diagnostics")]
async fn cloudflare_mailbox_alias_and_catch_all_lifecycle_syncs_mocked_rules() {
    let harness = support::setup().await;
    let admin = support::login(&harness.app, DEMO_ALICE_EMAIL).await;
    support::step_up(&harness.app, &admin).await;
    let headers = [
        ("cookie", admin.as_str()),
        ("origin", "http://localhost:8787"),
    ];
    harness
        .http
        .push_response(response(serde_json::json!({"success":true,"result":{}})))
        .expect("mock provider token validation");
    let saved = harness
        .app
        .put_json(
            "/api/admin/domains/dom_demo/providers",
            &serde_json::json!({
                "sending_provider":"memory",
                "receiving_provider":"cloudflare",
                "credentials":{"cloudflare":{"account_id":"acct_test","api_token":"token-test-never-real"}}
            }),
            &headers,
        )
        .await;
    assert_eq!(saved.status(), StatusCode::OK);

    let mailbox_address = "phase6-route@example.test";
    harness
        .http
        .push_response(cloudflare_zone("example.test"))
        .expect("mailbox zone");
    harness
        .http
        .push_response(routing_rules(serde_json::json!([])))
        .expect("mailbox rules");
    harness
        .http
        .push_response(routing_rules(routing_rule("rule_mailbox", mailbox_address)))
        .expect("mailbox rule create");
    let created = harness
        .app
        .post_json(
            "/api/admin/mailboxes",
            &serde_json::json!({
                "local_part":"phase6-route",
                "domain_id":"dom_demo",
                "owner_id":"usr_alice",
                "display_name":"Phase 6 Route"
            }),
            &headers,
        )
        .await;
    assert_eq!(created.status(), StatusCode::CREATED);
    let mailbox: serde_json::Value = serde_json::from_slice(created.body()).expect("mailbox JSON");
    let mailbox_id = mailbox["id"].as_str().expect("mailbox id");

    let alias_address = "phase6-alias@example.test";
    harness
        .http
        .push_response(cloudflare_zone("example.test"))
        .expect("alias zone");
    harness
        .http
        .push_response(routing_rules(serde_json::json!([])))
        .expect("alias rules");
    harness
        .http
        .push_response(routing_rules(routing_rule("rule_alias", alias_address)))
        .expect("alias rule create");
    let alias = harness
        .app
        .post_json(
            &format!("/api/admin/mailboxes/{mailbox_id}/aliases"),
            &serde_json::json!({"address":alias_address}),
            &headers,
        )
        .await;
    assert_eq!(alias.status(), StatusCode::OK);
    let alias: serde_json::Value = serde_json::from_slice(alias.body()).expect("alias JSON");
    let alias_id = alias["id"].as_str().expect("alias id");

    harness
        .http
        .push_response(cloudflare_zone("example.test"))
        .expect("alias delete zone");
    harness
        .http
        .push_response(routing_rules(serde_json::json!([routing_rule(
            "rule_alias",
            alias_address
        )])))
        .expect("alias delete rule list");
    harness
        .http
        .push_response(response(serde_json::json!({"success":true,"result":{}})))
        .expect("alias rule delete");
    let deleted_alias = harness
        .app
        .delete(
            &format!("/api/admin/mailboxes/{mailbox_id}/aliases/{alias_id}"),
            &headers,
        )
        .await;
    assert_eq!(deleted_alias.status(), StatusCode::OK);

    harness
        .http
        .push_response(cloudflare_zone("example.test"))
        .expect("catch-all zone");
    harness
        .http
        .push_response(response(serde_json::json!({
            "success":true,
            "result":{"id":"catch_all","enabled":true,"actions":[{"type":"worker","value":"wasi-mailer"}]}
        })))
        .expect("catch-all enable");
    let catch_all = harness
        .app
        .put_json(
            &format!("/api/admin/mailboxes/{mailbox_id}/catch-all"),
            &serde_json::json!({"enabled":true}),
            &headers,
        )
        .await;
    assert_eq!(catch_all.status(), StatusCode::OK);

    harness
        .http
        .push_response(cloudflare_zone("example.test"))
        .expect("mailbox delete zone");
    harness
        .http
        .push_response(routing_rules(serde_json::json!([routing_rule(
            "rule_mailbox",
            mailbox_address
        )])))
        .expect("mailbox delete rule list");
    harness
        .http
        .push_response(response(serde_json::json!({"success":true,"result":{}})))
        .expect("mailbox rule delete");
    harness
        .http
        .push_response(cloudflare_zone("example.test"))
        .expect("catch-all delete zone");
    harness
        .http
        .push_response(response(serde_json::json!({
            "success":true,
            "result":{"id":"catch_all","enabled":false,"actions":[{"type":"worker","value":"wasi-mailer"}]}
        })))
        .expect("catch-all disable");
    let body = Bytes::from(
        serde_json::to_vec(&serde_json::json!({"confirm_address":mailbox_address}))
            .expect("mailbox delete JSON"),
    );
    let deleted_mailbox = harness
        .app
        .request(
            Method::DELETE,
            &format!("/api/admin/mailboxes/{mailbox_id}"),
            &[
                ("content-type", "application/json"),
                ("cookie", admin.as_str()),
                ("origin", "http://localhost:8787"),
            ],
            body,
        )
        .await;
    assert_eq!(deleted_mailbox.status(), StatusCode::OK);

    let requests = harness.http.recorded_requests().expect("mocked requests");
    assert!(
        requests
            .iter()
            .all(|request| { request.url.starts_with("https://api.cloudflare.com/") })
    );
    assert!(requests.iter().any(|request| {
        request.method == "POST"
            && request.url.ends_with("/email/routing/rules")
            && String::from_utf8_lossy(request.body.as_ref()).contains(mailbox_address)
    }));
    assert!(requests.iter().any(|request| {
        request.method == "DELETE" && request.url.ends_with("/email/routing/rules/rule_alias")
    }));
    assert!(requests.iter().any(|request| {
        request.method == "PUT" && request.url.ends_with("/email/routing/rules/catch_all")
    }));
    assert!(
        harness
            .db
            .query_one(
                "SELECT id FROM mailboxes WHERE id = ?",
                &[wasi_forge::db::SqlValue::from(mailbox_id)],
            )
            .await
            .expect("deleted mailbox query")
            .is_none()
    );
}
