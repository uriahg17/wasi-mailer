//! Reusable HTML fragments for settings and form controls.

use html_escape::encode_text;

/// Renders a switch control.
#[must_use]
pub fn toggle(name: &str, checked: bool, label: &str) -> String {
    format!(
        r#"<label class="toggle"><input type="checkbox" role="switch" aria-label="{}" name="{}"{}><span class="toggle-track" aria-hidden="true"></span></label>"#,
        encode_text(label),
        encode_text(name),
        if checked { " checked" } else { "" },
    )
}

/// Renders a segmented selection control.
#[must_use]
pub fn segmented(name: &str, options: &[(&str, &str)], selected: &str) -> String {
    let mut html = format!(
        r#"<div class="settings-segmented" role="group" aria-label="{}">"#,
        encode_text(name)
    );
    for (value, label) in options {
        let is_selected = *value == selected;
        html.push_str(&format!(
            r#"<button type="button" data-setting-name="{}" data-setting-value="{}" aria-pressed="{}" class="{}">{}</button>"#,
            encode_text(name),
            encode_text(value),
            is_selected,
            if is_selected { "selected" } else { "" },
            encode_text(label),
        ));
    }
    html.push_str("</div>");
    html
}
