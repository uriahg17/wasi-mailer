//! S3-compatible object storage with AWS Signature Version 4.

use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use sha2::{Digest, Sha256};
use wasi_forge::error::{ForgeError, Result};
use wasi_forge::http_client::{HttpClient, HttpRequest, HttpResponse};
use wasi_forge::storage::{ObjectData, ObjectList, ObjectMeta, ObjectStore, validate_key};

use crate::aws_sigv4::{Credentials, sign_request};

/// Configuration for an AWS S3 or S3-compatible endpoint.
pub struct S3Config {
    endpoint: String,
    region: String,
    bucket: String,
    access_key_id: String,
    secret_access_key: String,
    path_style: bool,
}

impl S3Config {
    /// Validates and creates an S3-compatible store configuration.
    pub fn new(
        endpoint: impl Into<String>,
        region: impl Into<String>,
        bucket: impl Into<String>,
        access_key_id: impl Into<String>,
        secret_access_key: impl Into<String>,
        path_style: bool,
    ) -> Result<Self> {
        let endpoint = endpoint.into().trim_end_matches('/').to_owned();
        let region = region.into();
        let bucket = bucket.into();
        let access_key_id = access_key_id.into();
        let secret_access_key = secret_access_key.into();
        let uri: http::Uri = endpoint
            .parse()
            .map_err(|_| ForgeError::BadRequest("invalid S3 endpoint URL".to_owned()))?;
        if !matches!(uri.scheme_str(), Some("https" | "http"))
            || uri.authority().is_none()
            || uri.query().is_some()
            || (uri.scheme_str() == Some("http")
                && !matches!(
                    uri.host().unwrap_or_default(),
                    "localhost" | "127.0.0.1" | "::1"
                ))
        {
            return Err(ForgeError::BadRequest(
                "S3 endpoint must be HTTPS (HTTP is limited to loopback)".to_owned(),
            ));
        }
        if region.is_empty()
            || !region
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            || bucket.is_empty()
            || !bucket.bytes().all(|byte| {
                byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
            })
            || access_key_id.trim().is_empty()
            || secret_access_key.trim().is_empty()
        {
            return Err(ForgeError::BadRequest(
                "S3 region, bucket, access key, and secret key are required".to_owned(),
            ));
        }
        Ok(Self {
            endpoint,
            region,
            bucket,
            access_key_id,
            secret_access_key,
            path_style,
        })
    }

    /// Reads the common storage variables, returning `None` unless S3 was selected.
    pub fn from_env() -> Result<Option<Self>> {
        let storage = std::env::var("WASI_MAILER_STORAGE").unwrap_or_default();
        if storage.is_empty() || storage.eq_ignore_ascii_case("fs") {
            return Ok(None);
        }
        if !storage.eq_ignore_ascii_case("s3") {
            return Err(ForgeError::BadRequest(
                "WASI_MAILER_STORAGE must be `fs` or `s3`".to_owned(),
            ));
        }
        let required = |name: &str| {
            std::env::var(name)
                .map_err(|_| ForgeError::BadRequest(format!("missing storage setting {name}")))
        };
        let path_style = std::env::var("S3_PATH_STYLE")
            .unwrap_or_else(|_| "false".to_owned())
            .parse::<bool>()
            .map_err(|_| {
                ForgeError::BadRequest("S3_PATH_STYLE must be true or false".to_owned())
            })?;
        Self::new(
            required("S3_ENDPOINT")?,
            required("S3_REGION")?,
            required("S3_BUCKET")?,
            required("S3_ACCESS_KEY_ID")?,
            required("S3_SECRET_ACCESS_KEY")?,
            path_style,
        )
        .map(Some)
    }

    /// Builds configuration from runtime-provided environment values.
    pub fn from_values(
        endpoint: &str,
        region: &str,
        bucket: &str,
        access_key_id: &str,
        secret_access_key: &str,
        path_style: &str,
    ) -> Result<Self> {
        let path_style = path_style.parse::<bool>().map_err(|_| {
            ForgeError::BadRequest("S3_PATH_STYLE must be true or false".to_owned())
        })?;
        Self::new(
            endpoint,
            region,
            bucket,
            access_key_id,
            secret_access_key,
            path_style,
        )
    }
}

/// Runtime-neutral S3-compatible implementation of [`ObjectStore`].
pub struct S3Store {
    http: Arc<dyn HttpClient>,
    config: S3Config,
}

impl S3Store {
    /// Creates a store backed by the supplied runtime-neutral HTTP client.
    #[must_use]
    pub fn new(http: Arc<dyn HttpClient>, config: S3Config) -> Self {
        Self { http, config }
    }

    fn object_url(&self, key: &str) -> Result<String> {
        let uri: http::Uri = self
            .config
            .endpoint
            .parse()
            .map_err(|_| ForgeError::BadRequest("invalid S3 endpoint URL".to_owned()))?;
        let scheme = uri
            .scheme_str()
            .ok_or_else(|| ForgeError::BadRequest("S3 endpoint has no scheme".to_owned()))?;
        let authority = uri
            .authority()
            .ok_or_else(|| ForgeError::BadRequest("S3 endpoint has no host".to_owned()))?;
        let base_path = uri.path().trim_end_matches('/');
        let key = encode_path(key);
        if self.config.path_style {
            Ok(format!(
                "{scheme}://{authority}{base_path}/{}/{key}",
                self.config.bucket
            ))
        } else {
            Ok(format!(
                "{scheme}://{}.{authority}{base_path}/{key}",
                self.config.bucket
            ))
        }
    }

    fn list_url(&self, prefix: &str, limit: usize) -> Result<String> {
        let uri: http::Uri = self
            .config
            .endpoint
            .parse()
            .map_err(|_| ForgeError::BadRequest("invalid S3 endpoint URL".to_owned()))?;
        let scheme = uri
            .scheme_str()
            .ok_or_else(|| ForgeError::BadRequest("S3 endpoint has no scheme".to_owned()))?;
        let authority = uri
            .authority()
            .ok_or_else(|| ForgeError::BadRequest("S3 endpoint has no host".to_owned()))?;
        let base_path = uri.path().trim_end_matches('/');
        let (host, path) = if self.config.path_style {
            (
                authority.to_string(),
                format!("{base_path}/{}", self.config.bucket),
            )
        } else {
            (
                format!("{}.{authority}", self.config.bucket),
                base_path.to_owned(),
            )
        };
        Ok(format!(
            "{scheme}://{host}{path}?list-type=2&max-keys={}&prefix={}",
            limit.min(1000),
            encode_query(prefix)
        ))
    }

    async fn request(
        &self,
        method: &str,
        url: String,
        body: Bytes,
        extra_headers: Vec<(String, String)>,
    ) -> Result<HttpResponse> {
        let timestamp = crate::aws::timestamp_from_unix(crate::aws::current_unix()?)?;
        let mut headers = extra_headers;
        headers.push((
            "x-amz-content-sha256".to_owned(),
            hex::encode(Sha256::digest(&body)),
        ));
        let signed = sign_request(
            method,
            &url,
            &headers,
            &body,
            &self.config.region,
            "s3",
            Credentials {
                access_key_id: &self.config.access_key_id,
                secret_access_key: &self.config.secret_access_key,
                session_token: None,
            },
            &timestamp,
        )?;
        headers.push(("x-amz-date".to_owned(), timestamp));
        headers.push(("authorization".to_owned(), signed.authorization));
        let response = self
            .http
            .send(HttpRequest {
                method: method.to_owned(),
                url,
                headers,
                body,
            })
            .await?;
        Ok(response)
    }
}

#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
impl ObjectStore for S3Store {
    async fn get(&self, key: &str) -> Result<Option<ObjectData>> {
        let key = validate_key(key)?;
        let response = self
            .request("GET", self.object_url(key)?, Bytes::new(), Vec::new())
            .await?;
        if response.status == 404 {
            return Ok(None);
        }
        ensure_success("get", response.status)?;
        let meta = response_meta(key, &response, response.body.len() as u64);
        Ok(Some(ObjectData {
            bytes: response.body,
            meta,
        }))
    }

    async fn get_range(&self, key: &str, range: Range<u64>) -> Result<Option<ObjectData>> {
        let key = validate_key(key)?;
        if range.start >= range.end {
            let Some(meta) = self.head(key).await? else {
                return Ok(None);
            };
            return Ok(Some(ObjectData {
                bytes: Bytes::new(),
                meta,
            }));
        }
        let last = range.end - 1;
        let response = self
            .request(
                "GET",
                self.object_url(key)?,
                Bytes::new(),
                vec![("range".to_owned(), format!("bytes={}-{last}", range.start))],
            )
            .await?;
        if response.status == 404 {
            return Ok(None);
        }
        ensure_success("get range", response.status)?;
        let full_size = response
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-range"))
            .and_then(|(_, value)| value.rsplit('/').next())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(response.body.len() as u64);
        let meta = response_meta(key, &response, full_size);
        Ok(Some(ObjectData {
            bytes: response.body,
            meta,
        }))
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectMeta>> {
        let key = validate_key(key)?;
        let response = self
            .request("HEAD", self.object_url(key)?, Bytes::new(), Vec::new())
            .await?;
        if response.status == 404 {
            return Ok(None);
        }
        ensure_success("head", response.status)?;
        Ok(Some(response_meta(key, &response, 0)))
    }

    async fn put(&self, key: &str, body: Bytes, content_type: Option<&str>) -> Result<()> {
        let key = validate_key(key)?;
        let headers = content_type
            .map(|content_type| vec![("content-type".to_owned(), content_type.to_owned())])
            .unwrap_or_default();
        let response = self
            .request("PUT", self.object_url(key)?, body, headers)
            .await?;
        ensure_success("put", response.status)
    }

    async fn delete(&self, key: &str) -> Result<()> {
        let key = validate_key(key)?;
        let response = self
            .request("DELETE", self.object_url(key)?, Bytes::new(), Vec::new())
            .await?;
        if response.status == 404 {
            return Ok(());
        }
        ensure_success("delete", response.status)
    }

    async fn list(&self, prefix: &str, limit: usize) -> Result<ObjectList> {
        if limit == 0 {
            return Ok(ObjectList {
                objects: Vec::new(),
                next_cursor: None,
            });
        }
        let response = self
            .request(
                "GET",
                self.list_url(prefix, limit)?,
                Bytes::new(),
                Vec::new(),
            )
            .await?;
        ensure_success("list", response.status)?;
        let document = String::from_utf8_lossy(&response.body);
        let mut objects = Vec::new();
        for item in xml_blocks(&document, "Contents") {
            let Some(key) = xml_value(item, "Key") else {
                continue;
            };
            let key = html_escape::decode_html_entities(key).to_string();
            if validate_key(&key).is_err() {
                continue;
            }
            let size = xml_value(item, "Size")
                .and_then(|value| value.parse::<u64>().ok())
                .unwrap_or_default();
            objects.push(ObjectMeta {
                key,
                size,
                content_type: None,
            });
        }
        let truncated = xml_value(&document, "IsTruncated") == Some("true");
        let next_cursor = truncated
            .then(|| xml_value(&document, "NextContinuationToken"))
            .flatten()
            .map(|token| html_escape::decode_html_entities(token).to_string());
        Ok(ObjectList {
            objects,
            next_cursor,
        })
    }
}

fn ensure_success(action: &str, status: u16) -> Result<()> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    let message = format!("S3 {action} failed with HTTP {status}");
    Err(match status {
        400 => ForgeError::BadRequest(message),
        401 | 403 => ForgeError::Forbidden(message),
        404 => ForgeError::NotFound(message),
        409 => ForgeError::Conflict(message),
        _ => ForgeError::Internal(message),
    })
}

fn response_meta(key: &str, response: &HttpResponse, default_size: u64) -> ObjectMeta {
    let range_size = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-range"))
        .and_then(|(_, value)| value.rsplit('/').next())
        .and_then(|value| value.parse::<u64>().ok());
    let size = range_size
        .or_else(|| {
            response
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, value)| value.parse::<u64>().ok())
        })
        .unwrap_or(default_size);
    let content_type = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.clone());
    ObjectMeta {
        key: key.to_owned(),
        size,
        content_type,
    }
}

fn encode_path(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/') {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn encode_query(value: &str) -> String {
    value
        .bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

fn xml_blocks<'a>(document: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut blocks = Vec::new();
    let mut rest = document;
    while let Some(start) = rest.find(&open) {
        let content = &rest[start + open.len()..];
        let Some(end) = content.find(&close) else {
            break;
        };
        blocks.push(&content[..end]);
        rest = &content[end + close.len()..];
    }
    blocks
}

fn xml_value<'a>(document: &'a str, tag: &str) -> Option<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let start = document.find(&open)? + open.len();
    let content = &document[start..];
    let end = content.find(&close)?;
    Some(content[..end].trim())
}
