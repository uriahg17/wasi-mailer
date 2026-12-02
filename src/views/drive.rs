//! Drive views.

use super::icons::*;
use super::shell::{ShellContext, format_bytes, render_shell_page};
use crate::drive::{DriveFile, DriveFolder};
use html_escape::encode_text;

/// Renders the D2 + D3 Hybrid Drive Page (Gallery Cards + Dense Linear List with view switcher & icon actions).
#[must_use]
pub fn render_drive_page(
    ctx: &ShellContext<'_>,
    files: &[DriveFile],
    folders: &[DriveFolder],
    breadcrumbs: &[DriveFolder],
    current_folder: Option<&str>,
    storage_used: u64,
) -> String {
    let mut cards = String::new();
    let mut list_rows = String::new();
    let mut folder_cards = String::new();
    let mut folder_rows = String::new();

    let mut crumb_html = String::from(r#"<a href="/drive">Drive</a>"#);
    for folder in breadcrumbs {
        crumb_html.push_str(&format!(
            r#" <span aria-hidden="true">/</span> <a href="/drive?folder_id={id}">{name}</a>"#,
            id = encode_text(&folder.id),
            name = encode_text(&folder.name),
        ));
    }
    for folder in folders {
        let href = format!("/drive?folder_id={}", encode_text(&folder.id));
        folder_cards.push_str(&format!(
            r#"<article class="drive-folder-card" data-drive-folder="{id}" data-folder-drop="{id}" data-parent-id="{parent}" data-name="{name}">
  <a class="drive-folder-open" href="{href}" title="Open {name}">{ICO_FOLDER}<span>{name}</span></a>
  <button type="button" class="ico-btn sm" data-rename-folder="{id}" title="Rename folder" aria-label="Rename {name}">{ICO_EDIT}</button>
  <button type="button" class="ico-btn sm danger" data-delete-folder="{id}" title="Delete folder" aria-label="Delete {name}">{ICO_TRASH}</button>
</article>"#,
            id = encode_text(&folder.id),
            href = href,
            parent = encode_text(folder.parent_id.as_deref().unwrap_or("")),
            name = encode_text(&folder.name),
        ));
        folder_rows.push_str(&format!(
            r#"<div class="drive-list-row drive-folder-row" data-drive-folder="{id}" data-folder-drop="{id}" data-parent-id="{parent}" data-name="{name}">
  <a class="drive-folder-open" href="{href}">{ICO_FOLDER}<span>{name}</span></a>
  <span class="drive-list-actions"><button type="button" class="ico-btn sm" data-rename-folder="{id}" title="Rename folder" aria-label="Rename {name}">{ICO_EDIT}</button><button type="button" class="ico-btn sm danger" data-delete-folder="{id}" title="Delete folder" aria-label="Delete {name}">{ICO_TRASH}</button></span>
</div>"#,
            id = encode_text(&folder.id),
            href = href,
            parent = encode_text(folder.parent_id.as_deref().unwrap_or("")),
            name = encode_text(&folder.name),
        ));
    }

    for f in files {
        let is_img = f.content_type.to_ascii_lowercase().starts_with("image/")
            && crate::repo::is_safe_inline_mime(&f.content_type);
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
        let manage_actions = if f.can_manage {
            format!(
                r#"<button type="button" class="ico-btn sm danger" data-delete-drive="{id}" title="Delete" aria-label="Delete {name}">{ICO_TRASH}</button><button type="button" class="ico-btn sm" data-share-drive="{id}" title="Share" aria-label="Share {name}">{ICO_LINK}</button>"#,
                id = encode_text(&f.id),
                name = encode_text(&f.filename),
            )
        } else {
            String::new()
        };

        cards.push_str(&format!(
            r#"<div class="drive-card" draggable="true" data-drive-item="{id}" data-drive-cat="{cat}">
  <input class="drive-select" type="checkbox" data-select-drive="{id}" data-can-manage="{can_manage}" aria-label="Select {name}">
  <button type="button" class="drive-thumb" data-preview-url="/api/drive/files/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview {name}" aria-label="Preview {name}">{thumb}</button>
  <div class="drive-float-actions">
    <button type="button" class="ico-btn sm" data-preview-url="/api/drive/files/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview" aria-label="Preview {name}">{ICO_EYE}</button>
    <a class="ico-btn sm" href="/api/drive/files/{id}" download title="Download" aria-label="Download {name}">{ICO_DOWNLOAD}</a>
    {manage_actions}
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
            can_manage = f.can_manage,
            manage_actions = manage_actions,
        ));

        list_rows.push_str(&format!(
            r#"<div class="drive-list-row" draggable="true" data-drive-item="{id}" data-drive-cat="{cat}">
  <input class="drive-select" type="checkbox" data-select-drive="{id}" data-can-manage="{can_manage}" aria-label="Select {name}">
  <span class="drive-mini-thumb">{mini}</span>
  <span class="drive-file-name">{name}</span>
  <span class="drive-ext-badge" style="justify-self:start">{ext}</span>
  <span class="drive-file-meta" style="text-align:right">{size_s}</span>
  <span class="drive-list-actions">
    <button type="button" class="ico-btn sm" data-preview-url="/api/drive/files/{id}?disposition=inline" data-preview-name="{name}" data-preview-mime="{mime}" title="Preview" aria-label="Preview {name}">{ICO_EYE}</button>
    <a class="ico-btn sm" href="/api/drive/files/{id}" download title="Download" aria-label="Download {name}">{ICO_DOWNLOAD}</a>
    {manage_actions}
  </span>
</div>"#,
            id = encode_text(&f.id),
            name = encode_text(&f.filename),
            mime = encode_text(&f.content_type),
            can_manage = f.can_manage,
            manage_actions = manage_actions,
        ));
    }

    let empty = if files.is_empty() && folders.is_empty() {
        r#"<div class="empty-reader"><strong>Drive is empty</strong><span>Drop files anywhere or click the upload icon above</span></div>"#
    } else {
        ""
    };
    let storage_label = format!("{} of unlimited used", format_storage_size(storage_used));

    let content = format!(
        r#"<main class="pane page-pane">
  <div class="page-head drive-page-head">
    <div class="drive-title-group">
      <h1 class="page-title">Drive</h1>
      <span class="count-pill">{cnt}</span>
    </div>
    <div class="drive-filter-scroll">
      <div class="seg-pills">
        <button type="button" class="seg-btn active" data-drive-filter="all">All</button>
        <button type="button" class="seg-btn" data-drive-filter="images">Images</button>
        <button type="button" class="seg-btn" data-drive-filter="docs">Docs</button>
        <button type="button" class="seg-btn" data-drive-filter="data">Data</button>
      </div>
    </div>
  <div class="page-head-right drive-controls">
      <button type="button" class="ico-btn" id="drive-new-folder" title="New folder" aria-label="New folder">{ICO_FOLDER_PLUS}</button>
      <div class="seg-pills" role="group" aria-label="View mode">
        <button type="button" class="seg-btn active" data-drive-view="grid" title="Card gallery" aria-label="Grid view">{ICO_GRID}</button>
        <button type="button" class="seg-btn" data-drive-view="list" title="Dense list" aria-label="List view">{ICO_LIST}</button>
      </div>
      <input type="file" id="drive-file-input" multiple style="display:none">
      <button type="button" class="ico-btn accent-pill" id="drive-upload-btn" title="Upload file" aria-label="Upload file">{ICO_UPLOAD}</button>
    </div>
  </div>
  <nav class="drive-breadcrumbs" aria-label="Drive breadcrumbs">{breadcrumbs}</nav>
  <div class="drive-storage-meter" aria-label="{storage_label}">
    <span class="drive-storage-label">{storage_label}</span><div class="drive-storage-track" aria-hidden="true"><span style="width:{storage_percent}%;min-width:{storage_min_width}"></span></div>
  </div>
  <div class="drive-bulk-bar" id="drive-bulk-bar" hidden>
    <span id="drive-selection-count">0 selected</span>
    <select id="drive-bulk-destination" aria-label="Destination folder"><option value="">Drive root</option></select>
    <button type="button" class="ico-btn sm" id="drive-bulk-move" title="Move selected" aria-label="Move selected">{ICO_FOLDER}</button>
    <button type="button" class="ico-btn sm" id="drive-bulk-download" title="Download ZIP" aria-label="Download ZIP">{ICO_DOWNLOAD}</button>
    <button type="button" class="ico-btn sm danger" id="drive-bulk-delete" title="Delete selected" aria-label="Delete selected">{ICO_TRASH}</button>
  </div>
  <div class="drive-body" id="drive-dropzone" data-view="grid" data-current-folder="{current_folder}">
    <div class="drive-drop-overlay">Drop file to upload to Drive</div>
    {empty}
    <div class="drive-grid drive-folder-grid">{folder_cards}</div>
    <div class="drive-grid">{cards}</div>
    <div class="drive-list">{folder_rows}{list_rows}</div>
  </div>
  <div class="drive-upload-progress" id="drive-upload-progress" hidden></div>
  <div class="drive-share-dialog" id="drive-share-dialog" hidden>
    <section class="drive-share-panel" role="dialog" aria-modal="true" aria-labelledby="drive-share-title">
      <header><h2 id="drive-share-title">Share file</h2><button type="button" class="ico-btn sm" id="drive-share-close" title="Close" aria-label="Close share dialog">{ICO_X}</button></header>
      <form id="drive-share-form">
        <label>Share with<select name="visibility"><option value="workspace">Workspace user</option><option value="public">Anyone with link</option></select></label>
        <label data-share-workspace>User<select name="user_id"></select></label>
        <label data-share-permission>Permission<select name="permission"><option value="read">Can view</option><option value="write">Can edit</option></select></label>
        <label data-share-public hidden>Expires<input name="expires_at" type="datetime-local"></label>
        <label data-share-public hidden>Password (optional)<input name="password" type="password" minlength="8" autocomplete="new-password"></label>
        <button type="submit" class="ico-btn accent-pill" title="Create share" aria-label="Create share">{ICO_LINK}</button>
        <p id="drive-share-result" class="booking-muted" role="status"></p>
        <button type="button" class="ico-btn sm" id="drive-share-copy" hidden title="Copy public link" aria-label="Copy public link">{ICO_COPY}</button>
      </form>
      <div id="drive-existing-shares"></div>
    </section>
  </div>
</main>"#,
        cnt = files.len(),
        breadcrumbs = crumb_html,
        folder_cards = folder_cards,
        folder_rows = folder_rows,
        storage_label = storage_label,
        storage_percent =
            (storage_used as f64 / (5.0 * 1024.0 * 1024.0 * 1024.0) * 100.0).min(100.0),
        storage_min_width = if storage_used > 0 { "2px" } else { "0" },
        current_folder = encode_text(current_folder.unwrap_or("")),
    );
    render_shell_page(ctx, "Drive", &content)
}

fn format_storage_size(bytes: u64) -> String {
    let units = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit = units[0];
    for next_unit in units.iter().skip(1) {
        if value < 1024.0 {
            break;
        }
        value /= 1024.0;
        unit = next_unit;
    }
    let rounded = value.round();
    let display = if (value - rounded).abs() < 0.05 {
        format!("{rounded:.0}")
    } else {
        format!("{value:.1}")
    };
    format!("{display} {unit}")
}
