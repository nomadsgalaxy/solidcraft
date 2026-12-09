//! HTML host adapter for the same tokens and bundled typefaces as the egui UI kit.
use solidcraft_theme::Tokens;

pub fn css() -> String {
    fn properties(t: &Tokens) -> String {
        let mut out = String::new();
        // The DOM host follows ui-kit/actions.rs: keep the theme's accent ink when readable,
        // otherwise choose the strongest contrast from the same theme's foreground tokens.
        let ink = |fill| {
            let contrast = solidcraft_theme::contrast_ratio;
            if contrast(t.on_accent, fill) >= 4.5 {
                return t.on_accent;
            }
            [t.form_ink, t.on_accent, t.tab_on_fill_dark]
                .into_iter()
                .fold(t.on_accent, |best, candidate| if contrast(candidate, fill) > contrast(best, fill) { candidate } else { best })
        };
        let hovered = t.form_primary_fill.lerp_to_gamma(t.form_ink, 0.12);
        let pressed = t.form_primary_fill.lerp_to_gamma(t.form_ink, 0.24);
        for (name, color) in [
            ("bg", t.file_background),
            ("surface", t.file_surface),
            ("ink", t.form_ink),
            ("muted", t.form_dim),
            ("line", t.dialog_rule),
            ("border", t.control_border),
            ("accent", t.form_primary),
            ("primary", t.form_primary_fill),
            ("primary-ink", ink(t.form_primary_fill)),
            ("primary-hover", hovered),
            ("primary-hover-ink", ink(hovered)),
            ("primary-pressed", pressed),
            ("primary-pressed-ink", ink(pressed)),
            ("hover", t.hover),
            ("control", t.control_fill),
            ("selected", t.selected_bg),
            ("selected-ink", t.selected_ink),
            ("bar", t.app_bar),
            ("bar-ink", t.app_bar_text),
            ("panel", t.panel),
            ("footer", t.dialog_footer),
            ("error", t.form_error),
            ("error-fill", t.form_error_fill),
        ] {
            let [r, g, b, a] = color.to_srgba_unmultiplied();
            out += &format!("--{name}:rgba({r},{g},{b},{});", f32::from(a) / 255.0);
        }
        for (name, value) in [
            ("body", t.font_body),
            ("label", t.font_label),
            ("button", t.font_button),
            ("heading", t.font_heading),
            ("title", t.font_page_heading),
            ("small", t.font_small),
            ("control-height", t.control_height),
            ("card-width", t.form_card_width),
            ("label-width", t.form_label_width),
            ("label-wide", t.form_label_width + t.space_24 + t.space_10),
            ("footer-height", t.form_footer_height),
            ("nav-width", t.file_nav_width),
            ("nav-height", t.file_nav_height),
            ("inset-x", t.file_content_inset_x),
            ("inset-y", t.file_content_inset_y),
            ("section-gap", t.file_section_gap),
            ("s2", t.space_2),
            ("s4", t.space_4),
            ("s6", t.space_6),
            ("s8", t.space_8),
            ("s10", t.space_10),
            ("s12", t.space_12),
            ("s14", t.space_14),
            ("s16", t.space_16),
            ("s24", t.space_24),
            ("radius", f32::from(t.radius_md)),
            ("radius-sm", f32::from(t.radius_sm)),
        ] {
            out += &format!("--{name}:{value}px;");
        }
        out
    }
    format!(
        ":root{{color-scheme:light;{}}}@media(prefers-color-scheme:dark){{:root{{color-scheme:dark;{}}}}}{}",
        properties(&Tokens::light()),
        properties(&Tokens::dark()),
        super::CSS
    )
}

#[cfg(target_arch = "wasm32")]
pub fn fonts() -> String {
    fn face(name: &str, bytes: &[u8], weight: &str) -> String {
        let parts = js_sys::Array::new();
        parts.push(&js_sys::Uint8Array::from(bytes));
        let Ok(blob) = web_sys::Blob::new_with_u8_array_sequence(&parts) else { return String::new() };
        let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else { return String::new() };
        // The font URLs live for this document, just like the bundled egui font definitions.
        format!("@font-face{{font-family:'{name}';src:url('{url}') format('truetype');font-weight:{weight};font-display:swap;}}")
    }
    format!(
        "{}{}",
        face("SolidCraft Plex", solidcraft_look::fonts::PLEX_SANS, "100 900"),
        face("SolidCraft Mono", solidcraft_look::fonts::PLEX_MONO, "400")
    )
}
