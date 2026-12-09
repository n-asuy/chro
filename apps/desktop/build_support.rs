//! Pure helpers shared by the Windows resource build and its tests.
use base64::Engine as _;

pub fn decode_icon(encoded: &str) -> Result<Vec<u8>, base64::DecodeError> {
    let encoded = encoded.split_whitespace().collect::<String>();
    base64::engine::general_purpose::STANDARD.decode(encoded)
}

#[cfg(test)]
mod tests {
    #[test]
    fn bundled_windows_icon_decodes_wrapped_base64() {
        let bytes = super::decode_icon(include_str!("packaging/assets/icon.ico.b64")).unwrap();
        assert_eq!(&bytes[..4], &[0, 0, 1, 0]);
        assert!(bytes.len() > 1024);
    }
}
