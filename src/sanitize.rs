//! Defensive HTML email sanitizer backed by `ammonia`.

use std::collections::HashSet;

use ammonia::{Builder, UrlRelative};

/// Sanitizes untrusted HTML email bodies for safe browser rendering.
///
/// - Strips `<script>`, `<iframe>`, `<object>`, `<form>`, `<style>`, and event handlers (`on*`).
/// - Blocks remote images (`http:` / `https:` `<img>` tags) by default unless `allow_remote_images` is `true`,
///   preventing tracking pixels.
/// - Forces `rel="noopener noreferrer"` on all links.
#[must_use]
pub fn sanitize_email_html(raw_html: &str, allow_remote_images: bool) -> String {
    let mut builder = Builder::default();
    builder
        .link_rel(Some("noopener noreferrer"))
        .url_relative(UrlRelative::Deny);

    let mut schemes = HashSet::new();
    schemes.insert("mailto");
    schemes.insert("cid");
    if allow_remote_images {
        schemes.insert("http");
        schemes.insert("https");
    } else {
        // Still allow clicking http/https links, but remove `img` tags to block remote tracking pixels.
        schemes.insert("http");
        schemes.insert("https");
        builder.rm_tags(["img"]);
    }
    builder.url_schemes(schemes);

    builder.clean(raw_html).to_string()
}
