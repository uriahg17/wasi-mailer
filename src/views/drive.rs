//! Drive views.

use super::icons::*;
use super::shell::{ShellContext, format_bytes, render_shell_page};
use crate::drive::DriveFile;
use html_escape::encode_text;

/// Renders the D2 + D3 Hybrid Drive Page (Gallery Cards + Dense Linear List with view switcher & icon actions).
#[must_use]
pub fn render_drive_page(ctx: &ShellContext<'_>, files: &[DriveFile]) -> String {
    let mut cards = String::new();
    let mut list_rows = String::new();

    for f in files {
        let is_img = f.content_type.starts_with("image/");
        let ext = f
            .filename
            .rsplit('.')
            .next()
            .unwrap_or("FILE")
            .to_ascii_uppercase();
        let cat = if is_img {
            "images"
        } else if matches!(ext.as_str(), "JSON" | "CSV" | "XML" | "YAML") {
            "data"
        } else {
            "docs"
        };
        let thumb = if is_img {
            format!(
                r#"<img class="drive-thumb-img" src="/api/drive/files/{id}?disposition=inline" alt="{name}">"#,
                id = encode_text(&f.id),
                name = encode_text(&f.filename)
            )
        } else {
            format!(
                r#"<div class="drive-thumb-glyph">{ICO_FILE}<span class="drive-ext-badge">{ext}</span></div>"#
            )
        };
        let mini = if is_img {
            format!(
                r#"<img src="/api/drive/files/{id}?disposition=inline" alt="">"#,
                id = encode_text(&f.id)
            )
        } else {
            ICO_FILE.to_owned()
        };
        let size_s = format_bytes(f.size_bytes);

        cards.push_str(&format!(
            r#"<div class="drive-card" data-drive-item="{id}" data-drive-cat="{cat}">
  <button type="button" class="drive-thumb" data-preview-url="/api/drive/files/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview {name}">{thumb}</button>
  <div class="drive-float-actions">
    <button type="button" class="ico-btn sm" data-preview-url="/api/drive/files/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview" aria-label="Preview {name}">{ICO_EYE}</button>
    <a class="ico-btn sm" href="/api/drive/files/{id}" download title="Download" aria-label="Download {name}">{ICO_DOWNLOAD}</a>
    <button type="button" class="ico-btn sm danger" data-delete-drive="{id}" title="Delete" aria-label="Delete {name}">{ICO_TRASH}</button>
  </div>
  <div class="drive-card-foot">
    <div style="min-width:0">
      <div class="drive-file-name" title="{name}">{name}</div>
      <div class="drive-file-meta">{ext} · {size_s}</div>
    </div>
  </div>
</div>"#,
            id = encode_text(&f.id),
            name = encode_text(&f.filename),
            mime = encode_text(&f.content_type),
        ));

        list_rows.push_str(&format!(
            r#"<div class="drive-list-row" data-drive-item="{id}" data-drive-cat="{cat}">
  <span class="drive-mini-thumb">{mini}</span>
  <span class="drive-file-name">{name}</span>
  <span class="drive-ext-badge" style="justify-self:start">{ext}</span>
  <span class="drive-file-meta" style="text-align:right">{size_s}</span>
  <span class="drive-list-actions">
    <button type="button" class="ico-btn sm" data-preview-url="/api/drive/files/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview">{ICO_EYE}</button>
    <a class="ico-btn sm" href="/api/drive/files/{id}" download title="Download">{ICO_DOWNLOAD}</a>
    <button type="button" class="ico-btn sm danger" data-delete-drive="{id}" title="Delete">{ICO_TRASH}</button>
  </span>
</div>"#,
            id = encode_text(&f.id),
            name = encode_text(&f.filename),
            mime = encode_text(&f.content_type),
        ));
    }

    let empty = if files.is_empty() {
        r#"<div class="empty-reader"><strong>Drive is empty</strong><span>Drop files anywhere or click the upload icon above</span></div>"#
    } else {
        ""
    };

    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head">
    <div class="page-head-left">
      <h1 class="page-title">Drive</h1>
      <span class="count-pill">{cnt}</span>
      <div class="seg-pills" style="margin-left:8px">
        <button type="button" class="seg-btn active" data-drive-filter="all">All</button>
        <button type="button" class="seg-btn" data-drive-filter="images">Images</button>
        <button type="button" class="seg-btn" data-drive-filter="docs">Docs</button>
        <button type="button" class="seg-btn" data-drive-filter="data">Data</button>
      </div>
    </div>
    <div class="page-head-right">
      <div class="seg-pills" role="group" aria-label="View mode">
        <button type="button" class="seg-btn active" data-drive-view="grid" title="Card gallery">{ICO_GRID}</button>
        <button type="button" class="seg-btn" data-drive-view="list" title="Dense list">{ICO_LIST}</button>
      </div>
      <input type="file" id="drive-file-input" style="display:none">
      <button type="button" class="ico-btn accent-pill" id="drive-upload-btn" title="Upload file" aria-label="Upload file">{ICO_UPLOAD}</button>
    </div>
  </div>
  <div class="drive-body" id="drive-dropzone" data-view="grid">
    <div class="drive-drop-overlay">Drop file to upload to Drive</div>
    {empty}
    <div class="drive-grid">{cards}</div>
    <div class="drive-list">{list_rows}</div>
  </div>
</main>"#,
        cnt = files.len(),
    );
    render_shell_page(ctx, "Drive", &content)
}
