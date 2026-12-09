//! Small, transport-neutral helpers shared by contract consumers.

/// Compare equal-length secrets without data-dependent early exits.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |difference, (left, right)| difference | (left ^ right))
        == 0
}

/// Escape a value before interpolating it into a double-quoted XML attribute.
pub fn escape_xml_attr(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_comparison_rejects_mismatch() {
        assert!(constant_time_eq(b"same", b"same"));
        assert!(!constant_time_eq(b"same", b"sand"));
        assert!(!constant_time_eq(b"same", b"same-length"));
    }

    #[test]
    fn xml_attribute_escape_handles_all_delimiters() {
        assert_eq!(escape_xml_attr("<&\" >"), "&lt;&amp;&quot; &gt;");
    }
}
