//! Reusable HTML fragments for settings and form controls.

use html_escape::encode_text;

/// Renders a titled settings section with a description and body.
#[must_use]
pub fn settings_section(title: &str, desc: &str, body: &str) -> String {
    format!(
        r#"<section class="settings-section"><header><h2>{}</h2><p>{}</p></header><div class="settings-section-body">{body}</div></section>"#,
        encode_text(title),
        encode_text(desc),
    )
}

/// Renders a settings row containing a label, hint, and control.
#[must_use]
pub fn form_row(label: &str, hint: &str, control: &str) -> String {
    format!(
        r#"<div class="settings-form-row"><div><label>{}</label><p>{}</p></div><div>{control}</div></div>"#,
        encode_text(label),
        encode_text(hint),
    )
}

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

/// Renders an icon-only button with accessible labeling.
#[must_use]
pub fn icon_button(icon_svg: &str, label: &str, extra_attrs: &str) -> String {
    format!(
        r#"<button type="button" aria-label="{}" title="{}" {}>{icon_svg}</button>"#,
        encode_text(label),
        encode_text(label),
        extra_attrs,
    )
}
