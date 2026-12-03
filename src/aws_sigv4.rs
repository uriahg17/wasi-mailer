//! Clean-room AWS Signature Version 4 request signing.

use hmac::{Hmac, Mac};
use http::Uri;
use sha2::{Digest, Sha256};

use wasi_forge::error::{ForgeError, Result};

type HmacSha256 = Hmac<Sha256>;

/// Credentials used to calculate an AWS Signature Version 4 authorization header.
#[derive(Debug, Clone, Copy)]
pub struct Credentials<'a> {
    /// AWS access key ID.
    pub access_key_id: &'a str,
    /// AWS secret access key.
    pub secret_access_key: &'a str,
    /// Optional AWS session token.
    pub session_token: Option<&'a str>,
}

/// Intermediate values produced by a Signature Version 4 signing operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedRequest {
    /// Canonical request covered by the signature.
    pub canonical_request: String,
    /// String-to-sign derived from the canonical request.
    pub string_to_sign: String,
    /// Lowercase hexadecimal signature.
    pub signature: String,
    /// Value for the HTTP `Authorization` header.
    pub authorization: String,
}

/// Signs an HTTP request and returns the canonical request, string-to-sign and authorization.
///
/// `timestamp` must be an AWS basic ISO 8601 timestamp, such as `20150830T123600Z`.
#[expect(
    clippy::too_many_arguments,
    reason = "SigV4 signing requires all canonical request inputs"
)]
pub fn sign_request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: &[u8],
    region: &str,
    service: &str,
    credentials: Credentials<'_>,
    timestamp: &str,
) -> Result<SignedRequest> {
    if timestamp.len() != 16 || !timestamp.is_ascii() {
        return Err(ForgeError::BadRequest(
            "invalid AWS signing timestamp".to_owned(),
        ));
    }
    let date = timestamp
        .get(..8)
        .ok_or_else(|| ForgeError::BadRequest("invalid AWS signing timestamp".to_owned()))?;
    let uri: Uri = url
        .parse()
        .map_err(|_| ForgeError::BadRequest("invalid AWS signing URL".to_owned()))?;
    let authority = uri
        .authority()
        .ok_or_else(|| ForgeError::BadRequest("AWS signing URL has no host".to_owned()))?;
    let mut normalized_headers = headers
        .iter()
        .map(|(name, value)| (name.to_ascii_lowercase(), normalize_header_value(value)))
        .collect::<Vec<_>>();
    if !normalized_headers.iter().any(|(name, _)| name == "host") {
        normalized_headers.push(("host".to_owned(), authority.as_str().to_owned()));
    }
    if !normalized_headers
        .iter()
        .any(|(name, _)| name == "x-amz-date")
    {
        normalized_headers.push(("x-amz-date".to_owned(), timestamp.to_owned()));
    }
    if let Some(token) = credentials.session_token
        && !normalized_headers
            .iter()
            .any(|(name, _)| name == "x-amz-security-token")
    {
        normalized_headers.push(("x-amz-security-token".to_owned(), token.to_owned()));
    }
    normalized_headers.sort_by(|left, right| left.0.cmp(&right.0));

    let canonical_headers = canonical_headers(&normalized_headers);
    let signed_headers = normalized_headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>()
        .join(";");
    let path = canonical_uri(uri.path())?;
    let query = canonical_query(uri.query().unwrap_or_default())?;
    let payload_hash = hex::encode(Sha256::digest(body));
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        method.to_ascii_uppercase(),
        path,
        query,
        canonical_headers,
        signed_headers,
        payload_hash
    );
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let request_hash = hex::encode(Sha256::digest(canonical_request.as_bytes()));
    let string_to_sign = format!("AWS4-HMAC-SHA256\n{timestamp}\n{scope}\n{request_hash}");
    let signing_key = signing_key(credentials.secret_access_key, date, region, service)?;
    let signature = hmac_hex(&signing_key, string_to_sign.as_bytes())?;
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        credentials.access_key_id
    );
    Ok(SignedRequest {
        canonical_request,
        string_to_sign,
        signature,
        authorization,
    })
}

fn normalize_header_value(value: &str) -> String {
    value.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

fn canonical_headers(headers: &[(String, String)]) -> String {
    let mut canonical = String::new();
    let mut index = 0;
    while index < headers.len() {
        let name = headers[index].0.as_str();
        let mut values = Vec::new();
        while index < headers.len() && headers[index].0 == name {
            values.push(headers[index].1.as_str());
            index += 1;
        }
        canonical.push_str(name);
        canonical.push(':');
        canonical.push_str(&values.join(","));
        canonical.push('\n');
    }
    canonical
}

fn canonical_uri(path: &str) -> Result<String> {
    let path = if path.is_empty() { "/" } else { path };
    let bytes = path.as_bytes();
    let mut result = String::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            let high = bytes
                .get(index + 1)
                .and_then(|value| hex_nibble(*value))
                .ok_or_else(|| {
                    ForgeError::BadRequest("invalid percent escape in AWS path".to_owned())
                })?;
            let low = bytes
                .get(index + 2)
                .and_then(|value| hex_nibble(*value))
                .ok_or_else(|| {
                    ForgeError::BadRequest("invalid percent escape in AWS path".to_owned())
                })?;
            let decoded = (high << 4) | low;
            if is_unreserved(decoded) || decoded == b'/' {
                result.push(char::from(decoded));
            } else {
                result.push_str(&format!("%{decoded:02X}"));
            }
            index += 3;
        } else if is_unreserved(byte) || byte == b'/' {
            result.push(char::from(byte));
            index += 1;
        } else {
            result.push_str(&format!("%{byte:02X}"));
            index += 1;
        }
    }
    Ok(result)
}

fn canonical_query(query: &str) -> Result<String> {
    if query.is_empty() {
        return Ok(String::new());
    }
    let mut pairs = query
        .split('&')
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            Ok((
                percent_encode(&percent_decode(name)?)?,
                percent_encode(&percent_decode(value)?)?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    pairs.sort();
    Ok(pairs
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("&"))
}

fn percent_decode(value: &str) -> Result<Vec<u8>> {
    let bytes = value.as_bytes();
    let mut result = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = bytes
                .get(index + 1)
                .and_then(|byte| hex_nibble(*byte))
                .ok_or_else(|| {
                    ForgeError::BadRequest("invalid percent escape in AWS query".to_owned())
                })?;
            let low = bytes
                .get(index + 2)
                .and_then(|byte| hex_nibble(*byte))
                .ok_or_else(|| {
                    ForgeError::BadRequest("invalid percent escape in AWS query".to_owned())
                })?;
            result.push((high << 4) | low);
            index += 3;
        } else {
            result.push(bytes[index]);
            index += 1;
        }
    }
    Ok(result)
}

fn percent_encode(value: &[u8]) -> Result<String> {
    let mut result = String::with_capacity(value.len());
    for byte in value {
        if is_unreserved(*byte) {
            result.push(char::from(*byte));
        } else {
            result.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(result)
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
}

fn signing_key(secret: &str, date: &str, region: &str, service: &str) -> Result<Vec<u8>> {
    let mut date_key = HmacSha256::new_from_slice(format!("AWS4{secret}").as_bytes())
        .map_err(|_| ForgeError::Internal("invalid AWS signing key".to_owned()))?;
    date_key.update(date.as_bytes());
    let region_key = hmac_bytes(&date_key.finalize().into_bytes(), region.as_bytes())?;
    let service_key = hmac_bytes(&region_key, service.as_bytes())?;
    hmac_bytes(&service_key, b"aws4_request")
}

fn hmac_bytes(key: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|_| ForgeError::Internal("invalid AWS signing key".to_owned()))?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().to_vec())
}

fn hmac_hex(key: &[u8], data: &[u8]) -> Result<String> {
    Ok(hex::encode(hmac_bytes(key, data)?))
}

#[cfg(test)]
mod tests {
    use super::{Credentials, sign_request};

    const ACCESS_KEY: &str = "AKIDEXAMPLE";
    const SECRET_KEY: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";
    const TIMESTAMP: &str = "20150830T123600Z";

    #[test]
    #[expect(
        clippy::expect_used,
        reason = "AWS signing vector failures need actionable test diagnostics"
    )]
    fn aws_published_get_vanilla_vector() {
        let signed = sign_request(
            "GET",
            "https://example.amazonaws.com/",
            &[],
            b"",
            "us-east-1",
            "service",
            Credentials {
                access_key_id: ACCESS_KEY,
                secret_access_key: SECRET_KEY,
                session_token: None,
            },
            TIMESTAMP,
        )
        .expect("get-vanilla signing");
        assert_eq!(
            signed.canonical_request,
            "GET\n/\n\nhost:example.amazonaws.com\nx-amz-date:20150830T123600Z\n\nhost;x-amz-date\ne3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            signed.string_to_sign,
            "AWS4-HMAC-SHA256\n20150830T123600Z\n20150830/us-east-1/service/aws4_request\nbb579772317eb040ac9ed261061d46c1f17a8133879d6129b6e1c25292927e63"
        );
        assert_eq!(
            signed.signature,
            "5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    #[test]
    #[expect(
        clippy::expect_used,
        reason = "AWS signing vector failures need actionable test diagnostics"
    )]
    fn aws_published_post_form_vector() {
        let signed = sign_request(
            "POST",
            "https://example.amazonaws.com/",
            &[(
                "Content-Type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            )],
            b"Param1=value1",
            "us-east-1",
            "service",
            Credentials {
                access_key_id: ACCESS_KEY,
                secret_access_key: SECRET_KEY,
                session_token: None,
            },
            TIMESTAMP,
        )
        .expect("post form signing");
        assert_eq!(
            signed.canonical_request,
            "POST\n/\n\ncontent-type:application/x-www-form-urlencoded\nhost:example.amazonaws.com\nx-amz-date:20150830T123600Z\n\ncontent-type;host;x-amz-date\n9095672bbd1f56dfc5b65f3e153adc8731a4a654192329106275f4c7b24d0b6e"
        );
        assert_eq!(
            signed.string_to_sign,
            "AWS4-HMAC-SHA256\n20150830T123600Z\n20150830/us-east-1/service/aws4_request\n42a5e5bb34198acb3e84da4f085bb7927f2bc277ca766e6d19c73c2154021281"
        );
        assert_eq!(
            signed.signature,
            "ff11897932ad3f4e8b18135d722051e5ac45fc38421b1da7b9d196a0fe09473a"
        );
    }
}
