#![allow(missing_docs)]

use std::sync::Arc;

use bytes::Bytes;
use wasi_forge::error::ForgeError;
use wasi_forge::http_client::{HttpResponse, MemoryHttpClient};
use wasi_forge::storage::ObjectStore;
use wasi_mailer::storage_s3::{S3Config, S3Store};

#[expect(
    clippy::expect_used,
    reason = "valid mocked S3 configuration is required"
)]
fn store(http: Arc<MemoryHttpClient>, path_style: bool) -> S3Store {
    S3Store::new(
        http,
        S3Config::new(
            "https://s3.us-east-1.amazonaws.com",
            "us-east-1",
            "mail-bucket",
            "AKIDEXAMPLE",
            "test-secret",
            path_style,
        )
        .expect("valid S3 config"),
    )
}

#[tokio::test]
#[expect(clippy::expect_used, reason = "mocked S3 operations need diagnostics")]
async fn s3_requests_are_sigv4_signed_and_use_real_range_headers() {
    let http = Arc::new(MemoryHttpClient::new());
    http.push_response(HttpResponse {
        status: 200,
        headers: Vec::new(),
        body: Bytes::new(),
    })
    .expect("mock S3 put");
    http.push_response(HttpResponse {
        status: 206,
        headers: vec![
            ("content-range".to_owned(), "bytes 2-4/10".to_owned()),
            ("content-length".to_owned(), "3".to_owned()),
            ("content-type".to_owned(), "message/rfc822".to_owned()),
        ],
        body: Bytes::from_static(b"cde"),
    })
    .expect("mock S3 range");
    let store = store(Arc::clone(&http), true);
    store
        .put(
            "messages/test.eml",
            Bytes::from_static(b"abcdefghij"),
            Some("message/rfc822"),
        )
        .await
        .expect("S3 put");
    let object = store
        .get_range("messages/test.eml", 2..5)
        .await
        .expect("S3 range")
        .expect("object exists");
    assert_eq!(object.bytes, Bytes::from_static(b"cde"));
    assert_eq!(object.meta.size, 10);
    let requests = http.recorded_requests().expect("recorded S3 requests");
    assert_eq!(
        requests[0].url,
        "https://s3.us-east-1.amazonaws.com/mail-bucket/messages/test.eml"
    );
    assert_eq!(requests[0].method, "PUT");
    assert!(
        requests[0]
            .headers
            .iter()
            .any(|(name, value)| name == "authorization"
                && value.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/"))
    );
    assert!(
        requests[0]
            .headers
            .iter()
            .any(|(name, _)| name == "x-amz-content-sha256")
    );
    assert!(
        requests[1]
            .headers
            .iter()
            .any(|(name, value)| name == "range" && value == "bytes=2-4")
    );
    assert!(requests[1].headers.iter().any(
        |(name, value)| name == "authorization" && value.contains("SignedHeaders=host;range;")
    ));
}

#[tokio::test]
#[expect(clippy::expect_used, reason = "mocked S3 operations need diagnostics")]
async fn s3_maps_missing_objects_and_access_errors() {
    let http = Arc::new(MemoryHttpClient::new());
    http.push_response(HttpResponse {
        status: 404,
        headers: Vec::new(),
        body: Bytes::new(),
    })
    .expect("mock S3 missing response");
    http.push_response(HttpResponse {
        status: 403,
        headers: Vec::new(),
        body: Bytes::from_static(b"AccessDenied"),
    })
    .expect("mock S3 forbidden response");
    let store = store(Arc::clone(&http), false);
    assert!(
        store
            .get("absent.eml")
            .await
            .expect("404 means missing")
            .is_none()
    );
    assert!(matches!(
        store.get("denied.eml").await,
        Err(ForgeError::Forbidden(_))
    ));
    let requests = http.recorded_requests().expect("recorded S3 requests");
    assert_eq!(
        requests[0].url,
        "https://mail-bucket.s3.us-east-1.amazonaws.com/absent.eml"
    );
}

#[tokio::test]
#[expect(clippy::expect_used, reason = "mocked S3 listing needs diagnostics")]
async fn s3_lists_metadata_and_continuation_token() {
    let http = Arc::new(MemoryHttpClient::new());
    http.push_response(HttpResponse {
        status: 200,
        headers: Vec::new(),
        body: Bytes::from_static(
            b"<ListBucketResult><IsTruncated>true</IsTruncated><NextContinuationToken>next&amp;page</NextContinuationToken><Contents><Key>messages/one.eml</Key><Size>17</Size></Contents></ListBucketResult>",
        ),
    })
    .expect("mock S3 list");
    let store = store(Arc::clone(&http), true);
    let listed = store.list("messages/", 25).await.expect("S3 list");
    assert_eq!(listed.objects.len(), 1);
    assert_eq!(listed.objects[0].key, "messages/one.eml");
    assert_eq!(listed.objects[0].size, 17);
    assert_eq!(listed.next_cursor.as_deref(), Some("next&page"));
    let request = http
        .recorded_requests()
        .expect("recorded S3 list")
        .remove(0);
    assert!(request.url.contains("list-type=2"));
    assert!(request.url.contains("prefix=messages%2F"));
}
