use gpui::{Pixels, Point};

pub(in crate::shell) fn normalize_browser_url(input: &str) -> String {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return "about:blank".into();
    }
    let explicit_scheme = trimmed.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && chars.all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '.' | '-'))
    });
    if explicit_scheme || trimmed.starts_with("about:") {
        return trimmed.into();
    }
    if !trimmed.chars().any(char::is_whitespace) && trimmed.contains('.') {
        return format!("https://{trimmed}");
    }
    let mut query = String::with_capacity(trimmed.len());
    for byte in trimmed.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            query.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(query, "%{byte:02X}");
        }
    }
    format!("https://www.google.com/search?q={query}")
}

pub(in crate::shell) fn cdp_browser_page_coordinates(
    position: Point<Pixels>,
    bounds: Option<gpui::Bounds<Pixels>>,
    frame_dimensions: Option<(u32, u32)>,
    metadata: Option<&backend_protocol::ScreencastMetadata>,
) -> Option<(f64, f64)> {
    let bounds = bounds?;
    let (frame_width, frame_height) = frame_dimensions?;
    let metadata = metadata?;
    if frame_width == 0 || frame_height == 0 {
        return None;
    }
    let bounds_width = f64::from(f32::from(bounds.size.width));
    let bounds_height = f64::from(f32::from(bounds.size.height));
    let frame_width = f64::from(frame_width);
    let frame_height = f64::from(frame_height);
    let scale = (bounds_width / frame_width).min(bounds_height / frame_height);
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let draw_width = frame_width * scale;
    let draw_height = frame_height * scale;
    let draw_x = (bounds_width - draw_width) / 2.0;
    let draw_y = (bounds_height - draw_height) / 2.0;
    let local_x = f64::from(f32::from(position.x - bounds.origin.x));
    let local_y = f64::from(f32::from(position.y - bounds.origin.y));
    let image_x = (local_x - draw_x) / scale;
    let image_y = (local_y - draw_y) / scale;
    if image_x < 0.0 || image_y < 0.0 || image_x > frame_width || image_y > frame_height {
        return None;
    }
    Some((
        image_x / frame_width * metadata.device_width,
        image_y / frame_height * metadata.device_height,
    ))
}

pub(in crate::shell) fn cdp_browser_key_name(key: &str, key_char: Option<&str>) -> Option<String> {
    let normalized = match key.to_ascii_lowercase().as_str() {
        "return" | "enter" => "Enter",
        "tab" => "Tab",
        "backspace" => "Backspace",
        "escape" | "esc" => "Escape",
        "delete" => "Delete",
        "left" | "arrowleft" => "ArrowLeft",
        "up" | "arrowup" => "ArrowUp",
        "right" | "arrowright" => "ArrowRight",
        "down" | "arrowdown" => "ArrowDown",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "space" => " ",
        _ => {
            if let Some(character) =
                key_char.filter(|character| character.encode_utf16().count() == 1)
            {
                return Some(character.to_string());
            }
            if key.encode_utf16().count() == 1 {
                return Some(key.to_string());
            }
            return None;
        }
    };
    Some(normalized.into())
}

pub(in crate::shell) fn cdp_browser_modifier_bits(modifiers: gpui::Modifiers) -> i64 {
    i64::from(modifiers.alt)
        | (i64::from(modifiers.control) << 1)
        | (i64::from(modifiers.platform) << 2)
        | (i64::from(modifiers.shift) << 3)
}

pub(in crate::shell) fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut cursor = 2usize;
    while cursor < bytes.len() {
        while bytes.get(cursor) == Some(&0xff) {
            cursor += 1;
        }
        let marker = *bytes.get(cursor)?;
        cursor += 1;
        if marker == 0xd9 || marker == 0xda {
            return None;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        let segment_length = usize::from(u16::from_be_bytes([
            *bytes.get(cursor)?,
            *bytes.get(cursor + 1)?,
        ]));
        if segment_length < 2 || cursor.checked_add(segment_length)? > bytes.len() {
            return None;
        }
        if matches!(
            marker,
            0xc0 | 0xc1
                | 0xc2
                | 0xc3
                | 0xc5
                | 0xc6
                | 0xc7
                | 0xc9
                | 0xca
                | 0xcb
                | 0xcd
                | 0xce
                | 0xcf
        ) {
            if segment_length < 7 {
                return None;
            }
            let height = u32::from(u16::from_be_bytes([
                *bytes.get(cursor + 3)?,
                *bytes.get(cursor + 4)?,
            ]));
            let width = u32::from(u16::from_be_bytes([
                *bytes.get(cursor + 5)?,
                *bytes.get(cursor + 6)?,
            ]));
            return (width > 0 && height > 0).then_some((width, height));
        }
        cursor += segment_length;
    }
    None
}
