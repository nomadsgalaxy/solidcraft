//! Keep link passwords intact across the browser's ASCII header boundary.

fn encode(password: &str) -> String {
    // Match encodeURIComponent, including the punctuation it leaves unchanged.
    const COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    percent_encoding::utf8_percent_encode(password, COMPONENT).to_string()
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn set(headers: &web_sys::Headers, password: &str) -> Result<(), wasm_bindgen::JsValue> {
    if password.is_empty() {
        return Ok(());
    }
    headers.set("X-Link-Password-Encoding", "percent")?;
    headers.set("X-Link-Password", &encode(password))
}

#[cfg(test)]
mod tests {
    #[test]
    fn unicode_spaces_and_literal_percent_survive_the_header_boundary() {
        assert_eq!(super::encode("a -_.!~*'()%+🦀"), "a%20-_.!~*'()%25%2B%F0%9F%A6%80");
        for password in ["  café 🔒 password  ", "%20+&?#/", "\tline\r\n", "plain-password"] {
            let wire = super::encode(password);
            assert!(wire.is_ascii());
            assert!(!wire.bytes().any(|c| c.is_ascii_whitespace()));
            assert_eq!(percent_encoding::percent_decode_str(&wire).decode_utf8().as_deref(), Ok(password));
        }
    }
}
