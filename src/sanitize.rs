//! Defensive HTML email sanitizer backed by `ammonia`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};

use ammonia::{Builder, UrlRelative};

/// Result of sanitizing an HTML email body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizeReport {
    /// Safe HTML ready for browser rendering.
    pub html: String,
    /// Number of remote `http:` / `https:` images blocked when remote images are disabled.
    pub blocked_remote_images: usize,
}

/// Sanitizes untrusted HTML email bodies and reports how many remote images were blocked.
///
/// - Strips `<script>`, `<iframe>`, `<object>`, `<form>`, `<style>`, and event handlers (`on*`).
/// - Preserves safe `cid:` inline attachment images even when remote images are blocked.
/// - Blocks remote `http:` / `https:` images by default (`allow_remote_images == false`) and returns
///   `blocked_remote_images` so the UI can display an opt-in privacy banner.
/// - Forces `rel="noopener noreferrer"` on all links.
#[must_use]
pub fn sanitize_email_html_report(raw_html: &str, allow_remote_images: bool) -> SanitizeReport {
    let blocked_count = AtomicUsize::new(0);
    let lower = raw_html.to_ascii_lowercase();
    let has_cid_img = lower.contains("cid:");

    // Count remote http(s) <img references when remote images are blocked.
    if !allow_remote_images {
        let mut rest = lower.as_str();
        while let Some(pos) = rest.find("<img") {
            let after = &rest[pos + 4..];
            let end = after.find('>').unwrap_or(after.len());
            let tag = &after[..end];
            if tag.contains("http://")
                || tag.contains("https://")
                || tag.contains("src=\"//")
                || tag.contains("src='//")
            {
                blocked_count.fetch_add(1, Ordering::Relaxed);
            }
            rest = &after[end..];
        }
    }

    let mut builder = Builder::default();
    builder
        .link_rel(Some("noopener noreferrer"))
        .url_relative(UrlRelative::Deny);

    let mut schemes = HashSet::new();
    schemes.insert("mailto");
    schemes.insert("cid");
    schemes.insert("http");
    schemes.insert("https");
    builder.url_schemes(schemes);

    if !allow_remote_images {
        if has_cid_img {
            builder.attribute_filter(|element, attribute, value| {
                if element == "img" && attribute == "src" {
                    let v = value.trim().to_ascii_lowercase();
                    if v.starts_with("cid:") {
                        return Some(value.into());
                    }
                    return None;
                }
                Some(value.into())
            });
        } else {
            builder.rm_tags(["img"]);
        }
    }

    SanitizeReport {
        html: builder.clean(raw_html).to_string(),
        blocked_remote_images: blocked_count.load(Ordering::Relaxed),
    }
}

/// Sanitizes untrusted HTML email bodies for safe browser rendering.
#[must_use]
pub fn sanitize_email_html(raw_html: &str, allow_remote_images: bool) -> String {
    sanitize_email_html_report(raw_html, allow_remote_images).html
}
