pub(in crate::shell) fn utf16_offset_to_byte(text: &str, offset: usize) -> usize {
    let mut utf16_offset = 0usize;
    for (byte_offset, character) in text.char_indices() {
        if utf16_offset >= offset {
            return byte_offset;
        }
        utf16_offset = utf16_offset.saturating_add(character.len_utf16());
        if utf16_offset > offset {
            return byte_offset;
        }
    }
    text.len()
}

pub(in crate::shell) fn truncate_utf16_with_ellipsis(text: &str, max_units: usize) -> String {
    let utf16 = text.encode_utf16().collect::<Vec<_>>();
    if utf16.len() <= max_units {
        return text.to_string();
    }
    let mut truncated = String::from_utf16_lossy(&utf16[..max_units]);
    truncated.truncate(truncated.trim_end().len());
    truncated.push('…');
    truncated
}
