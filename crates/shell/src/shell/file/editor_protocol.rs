use std::ops::Range;

use crate::shell::text_util::utf16_offset_to_byte;
use domain_rules::prompt_markup::{AnnotationRect, AnnotationViewport, PageAnnotation};

/// Upper bounds for page-controlled strings carried into a prompt.
const ANNOTATION_SELECTOR_LIMIT: usize = 512;
const ANNOTATION_ELEMENT_LIMIT: usize = 160;
const ANNOTATION_TEXT_LIMIT: usize = 240;
const ANNOTATION_COMMENT_LIMIT: usize = 4000;

fn clip(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

fn round_coordinate(value: &serde_json::Value) -> Option<i64> {
    let value = value.as_f64().filter(|value| value.is_finite())?;
    Some(value.round() as i64)
}

/// The previewed document is arbitrary project HTML and can post the same
/// shapes itself. That is acceptable because a reported note only lands in the
/// tray, where the user reads it before choosing to send it, but it is why
/// every field is validated and clipped here.
fn parse_annotation_note(value: &serde_json::Value) -> Option<PageAnnotation> {
    let comment = clip(
        value.get("comment")?.as_str()?.trim(),
        ANNOTATION_COMMENT_LIMIT,
    );
    if comment.is_empty() {
        return None;
    }
    let rect = value.get("rect")?;
    Some(PageAnnotation {
        selector: clip(value.get("selector")?.as_str()?, ANNOTATION_SELECTOR_LIMIT),
        element: clip(value.get("element")?.as_str()?, ANNOTATION_ELEMENT_LIMIT),
        text: value
            .get("text")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| clip(text, ANNOTATION_TEXT_LIMIT)),
        rect: AnnotationRect {
            x: round_coordinate(rect.get("x")?)?,
            y: round_coordinate(rect.get("y")?)?,
            width: round_coordinate(rect.get("width")?)?,
            height: round_coordinate(rect.get("height")?)?,
        },
        comment,
    })
}

fn parse_annotation_viewport(value: &serde_json::Value) -> Option<AnnotationViewport> {
    let width = round_coordinate(value.get("width")?)?;
    let height = round_coordinate(value.get("height")?)?;
    (width > 0 && height > 0).then_some(AnnotationViewport { width, height })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum CodeMirrorIpcEvent {
    Change {
        content: String,
        anchor: usize,
        head: usize,
    },
    Selection {
        anchor: usize,
        head: usize,
    },
    PropertyEdit {
        key: String,
        operation: String,
        value: serde_json::Value,
    },
    DocumentTitle {
        title: String,
    },
    FrontmatterSource,
    ChangesRequest,
    FindRequest,
    SaveRequest,
    InternalLink {
        path: String,
    },
    EmbedLink {
        path: String,
        embed_type: Option<String>,
    },
    ExternalLink {
        url: String,
    },
    Ready,
}

/// Which of a file's editor pages an event came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum CodeMirrorSurface {
    Editor,
    FrontmatterBody,
    Changes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum HtmlPreviewIpcEvent {
    Link {
        href: String,
        url: String,
        local: bool,
    },
    MediaMetadata {
        width: Option<u32>,
        height: Option<u32>,
        pages: Option<u32>,
    },
    ExitFullscreen,
    AnnotateReady,
    AnnotateExit,
    AnnotateAdd {
        note: Box<PageAnnotation>,
        viewport: Option<AnnotationViewport>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum HtmlPreviewLinkTarget {
    File(String),
    External(String),
}

pub(in crate::shell) fn parse_html_preview_ipc_message(
    message: String,
) -> Option<HtmlPreviewIpcEvent> {
    if message.len() > 64 * 1024 {
        return None;
    }
    let message = serde_json::from_str::<serde_json::Value>(&message).ok()?;
    match message.get("type")?.as_str()? {
        "chro:preview-link" => Some(HtmlPreviewIpcEvent::Link {
            href: message.get("href")?.as_str()?.to_string(),
            url: message.get("url")?.as_str()?.to_string(),
            local: message.get("local")?.as_bool()?,
        }),
        "chro:media-metadata" => {
            let number = |key| {
                message
                    .get(key)
                    .and_then(serde_json::Value::as_u64)
                    .and_then(|value| u32::try_from(value).ok())
                    .filter(|value| *value > 0)
            };
            Some(HtmlPreviewIpcEvent::MediaMetadata {
                width: number("width"),
                height: number("height"),
                pages: number("pages"),
            })
        }
        "chro:preview-exit-fullscreen" => Some(HtmlPreviewIpcEvent::ExitFullscreen),
        "chro:annotate-ready" => Some(HtmlPreviewIpcEvent::AnnotateReady),
        "chro:annotate-exit" => Some(HtmlPreviewIpcEvent::AnnotateExit),
        "chro:annotate-add" => Some(HtmlPreviewIpcEvent::AnnotateAdd {
            note: Box::new(parse_annotation_note(message.get("note")?)?),
            viewport: message.get("viewport").and_then(parse_annotation_viewport),
        }),
        _ => None,
    }
}

pub(in crate::shell) fn resolve_html_preview_link(
    event: &HtmlPreviewIpcEvent,
    document_path: &str,
) -> Option<HtmlPreviewLinkTarget> {
    let HtmlPreviewIpcEvent::Link { href, url, local } = event else {
        return None;
    };
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') {
        return None;
    }
    if !local {
        let parsed = url::Url::parse(url).ok()?;
        return matches!(parsed.scheme(), "http" | "https" | "mailto")
            .then(|| HtmlPreviewLinkTarget::External(url.clone()));
    }
    if href.starts_with("//") || html_link_has_scheme(href) {
        return None;
    }
    let path = href
        .split('#')
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default();
    if path.is_empty() {
        return None;
    }
    let decoded = path
        .split('/')
        .map(|segment| {
            percent_encoding::percent_decode_str(segment)
                .decode_utf8()
                .map_or_else(|_| segment.to_string(), |decoded| decoded.into_owned())
        })
        .collect::<Vec<_>>()
        .join("/");
    resolve_editor_workspace_path(document_path, &decoded).map(HtmlPreviewLinkTarget::File)
}

fn html_link_has_scheme(href: &str) -> bool {
    let Some((scheme, _)) = href.split_once(':') else {
        return false;
    };
    !scheme.is_empty()
        && scheme
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphabetic())
        && scheme.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
}

pub(in crate::shell) fn parse_codemirror_ipc_message(
    message: String,
) -> Option<CodeMirrorIpcEvent> {
    if message.len() > 32 * 1024 * 1024 + 1_024 {
        return None;
    }
    let message = serde_json::from_str::<serde_json::Value>(&message).ok()?;
    let event_type = message.get("type")?.as_str()?;
    let position = |key: &str| {
        message
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .and_then(|position| usize::try_from(position).ok())
    };
    let bounded_string = |key: &str, limit: usize| {
        message
            .get(key)
            .and_then(serde_json::Value::as_str)
            .filter(|value| value.len() <= limit)
            .map(str::to_string)
    };
    match event_type {
        "editor-change" => Some(CodeMirrorIpcEvent::Change {
            content: bounded_string("content", 32 * 1024 * 1024)?,
            anchor: position("anchor")?,
            head: position("head")?,
        }),
        "editor-selection" => Some(CodeMirrorIpcEvent::Selection {
            anchor: position("anchor")?,
            head: position("head")?,
        }),
        "property-edit" => Some(CodeMirrorIpcEvent::PropertyEdit {
            key: bounded_string("key", 4096)?,
            operation: bounded_string("operation", 32)?,
            value: message.get("value")?.clone(),
        }),
        "document-title" => Some(CodeMirrorIpcEvent::DocumentTitle {
            title: bounded_string("title", 4096)?,
        }),
        "frontmatter-source" => Some(CodeMirrorIpcEvent::FrontmatterSource),
        "changes-request" => Some(CodeMirrorIpcEvent::ChangesRequest),
        "find-request" => Some(CodeMirrorIpcEvent::FindRequest),
        "save-request" => Some(CodeMirrorIpcEvent::SaveRequest),
        "internal-link" => Some(CodeMirrorIpcEvent::InternalLink {
            path: bounded_string("path", 4_096)?,
        }),
        "embed-click" => Some(CodeMirrorIpcEvent::EmbedLink {
            path: bounded_string("path", 4_096)?,
            embed_type: bounded_string("embedType", 64),
        }),
        "external-link" => Some(CodeMirrorIpcEvent::ExternalLink {
            url: bounded_string("url", 16_384)?,
        }),
        "editor-ready" => Some(CodeMirrorIpcEvent::Ready),
        _ => None,
    }
}

pub(in crate::shell) fn evaluate_codemirror_command(
    native_view: &crate::surface_slot::SurfaceSlot,
    command: serde_json::Value,
) {
    let script = format!("window.chroEditorCommand && window.chroEditorCommand({command});");
    native_view.command(ui_core::host::SurfaceCommand::Script(script));
}

pub(in crate::shell) fn utf16_offset_to_char_offset(content: &str, offset: usize) -> usize {
    content[..utf16_offset_to_byte(content, offset)]
        .chars()
        .count()
}

pub(in crate::shell) fn utf16_range_to_byte_range(
    content: &str,
    anchor: usize,
    head: usize,
) -> Range<usize> {
    let start = utf16_offset_to_byte(content, anchor.min(head));
    let end = utf16_offset_to_byte(content, anchor.max(head));
    start..end
}

pub(in crate::shell) fn editor_selection_from_utf16(
    content: &str,
    anchor: usize,
    head: usize,
) -> editor_view::TextSelection {
    editor_view::TextSelection {
        anchor: utf16_offset_to_char_offset(content, anchor),
        head: utf16_offset_to_char_offset(content, head),
    }
}

pub(in crate::shell) fn resolve_editor_workspace_path(
    current_path: &str,
    target: &str,
) -> Option<String> {
    let target = target
        .split(['#', '?'])
        .next()
        .unwrap_or_default()
        .trim()
        .replace('\\', "/");
    if target.is_empty()
        || target.contains("://")
        || target.starts_with("data:")
        || target.starts_with("blob:")
    {
        return None;
    }
    let combined = if target.starts_with('/') {
        target.trim_start_matches('/').to_string()
    } else {
        let parent = current_path
            .rsplit_once('/')
            .map(|(parent, _)| parent)
            .unwrap_or_default();
        if parent.is_empty() {
            target
        } else {
            format!("{parent}/{target}")
        }
    };
    let mut parts = Vec::new();
    for part in combined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| {
        format!(
            "{}{}",
            if current_path.starts_with('/') {
                "/"
            } else {
                ""
            },
            parts.join("/")
        )
    })
}

pub(in crate::shell) fn editor_markdown_link_name(target: &str) -> Option<(String, String)> {
    let clean = target.split(['#', '?']).next()?.trim().replace('\\', "/");
    let file_name = clean.rsplit('/').next()?.trim();
    if file_name.is_empty() {
        return None;
    }
    let stem = file_name.strip_suffix(".md").unwrap_or(file_name).trim();
    (!stem.is_empty()).then(|| (stem.to_string(), format!("{stem}.md")))
}

pub(in crate::shell) fn file_editor_presentation(
    kind: editor_view::DocumentKind,
    config: &backend_protocol::EditorConfig,
) -> (bool, f32, f32) {
    let code_mode = !matches!(kind, editor_view::DocumentKind::Prose);
    let code_size_adjustment = if code_mode { 1.0 } else { 0.0 };
    let text_size = f32::from(config.font_size).max(8.0) - code_size_adjustment;
    (
        code_mode || config.show_line_numbers,
        text_size,
        (text_size * config.line_height.clamp(1.0, 3.0)).max(text_size),
    )
}

pub(in crate::shell) const EDITOR_FONT_SIZES: &[u8] = &[12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32];
pub(in crate::shell) const EDITOR_LINE_HEIGHTS: &[f32] =
    &[1.0, 1.2, 1.4, 1.5, 1.6, 1.8, 2.0, 2.2, 2.5];

pub(in crate::shell) fn adjacent_editor_font_size(current: u8, direction: isize) -> u8 {
    if direction < 0 {
        EDITOR_FONT_SIZES
            .iter()
            .rev()
            .copied()
            .find(|size| *size < current)
            .unwrap_or(current)
    } else {
        EDITOR_FONT_SIZES
            .iter()
            .copied()
            .find(|size| *size > current)
            .unwrap_or(current)
    }
}

pub(in crate::shell) fn adjacent_editor_line_height(current: f32, direction: isize) -> f32 {
    if direction < 0 {
        EDITOR_LINE_HEIGHTS
            .iter()
            .rev()
            .copied()
            .find(|line_height| *line_height < current - f32::EPSILON)
            .unwrap_or(current)
    } else {
        EDITOR_LINE_HEIGHTS
            .iter()
            .copied()
            .find(|line_height| *line_height > current + f32::EPSILON)
            .unwrap_or(current)
    }
}

pub(in crate::shell) fn line_start_utf16(content: &str, line: usize) -> usize {
    let preceding = line
        .saturating_sub(1)
        .min(content.bytes().filter(|byte| *byte == b'\n').count());
    content
        .split('\n')
        .take(preceding)
        .map(|line| line.encode_utf16().count() + 1)
        .sum()
}

pub(in crate::shell) fn line_column_utf16(content: &str, line: usize, column: usize) -> usize {
    let offset = line_start_utf16(content, line);
    let length = content
        .encode_utf16()
        .skip(offset)
        .take_while(|unit| *unit != u16::from(b'\n') && *unit != u16::from(b'\r'))
        .count();
    offset + column.saturating_sub(1).min(length)
}

#[cfg(test)]
mod line_reveal_tests {
    use super::*;

    #[test]
    fn conversation_positions_preserve_utf16_columns_without_crossing_lines() {
        assert_eq!(line_column_utf16("first\n日abc\nlast", 2, 3), 8);
        assert_eq!(line_column_utf16("first\n日abc\nlast", 2, 100), 10);
        assert_eq!(line_column_utf16("first\n日abc\nlast", 2, 0), 6);
    }

    #[test]
    fn line_reveal_clamps_and_converts_non_bmp_text_to_utf16() {
        let content = "a😀\r\nβ\nz";
        assert_eq!(line_start_utf16(content, 0), 0);
        assert_eq!(line_start_utf16(content, 2), 5);
        assert_eq!(line_start_utf16(content, 3), 7);
        assert_eq!(line_start_utf16(content, 100), 7);
        assert_eq!(line_start_utf16("", 100), 0);
        assert_eq!(line_start_utf16("a\n", 2), 2);
    }
}

#[cfg(test)]
mod annotation_tests {
    use super::*;

    fn add_message(note: serde_json::Value) -> String {
        serde_json::json!({
            "type": "chro:annotate-add",
            "note": note,
            "viewport": { "width": 1280.4, "height": 800.0 },
        })
        .to_string()
    }

    fn note() -> serde_json::Value {
        serde_json::json!({
            "selector": "#hero > h1",
            "element": "h1",
            "text": "  Hello  ",
            "rect": { "x": 1.4, "y": 2.6, "width": 100.0, "height": 20.0 },
            "comment": "  shorter  ",
        })
    }

    #[test]
    fn a_reported_note_is_rounded_and_trimmed() {
        let Some(HtmlPreviewIpcEvent::AnnotateAdd { note, viewport }) =
            parse_html_preview_ipc_message(add_message(note()))
        else {
            panic!("expected a note");
        };
        assert_eq!(note.comment, "shorter");
        assert_eq!(note.text.as_deref(), Some("Hello"));
        assert_eq!(
            note.rect,
            AnnotationRect {
                x: 1,
                y: 3,
                width: 100,
                height: 20
            }
        );
        assert_eq!(
            viewport,
            Some(AnnotationViewport {
                width: 1280,
                height: 800
            })
        );
    }

    #[test]
    fn page_controlled_strings_are_clipped() {
        let mut long = note();
        long["comment"] = serde_json::json!("x".repeat(9_000));
        long["selector"] = serde_json::json!("s".repeat(9_000));
        let Some(HtmlPreviewIpcEvent::AnnotateAdd { note, .. }) =
            parse_html_preview_ipc_message(add_message(long))
        else {
            panic!("expected a note");
        };
        assert_eq!(note.comment.len(), ANNOTATION_COMMENT_LIMIT);
        assert_eq!(note.selector.len(), ANNOTATION_SELECTOR_LIMIT);
    }

    #[test]
    fn a_malformed_or_empty_note_is_dropped() {
        let mut empty = note();
        empty["comment"] = serde_json::json!("   ");
        assert_eq!(parse_html_preview_ipc_message(add_message(empty)), None);
        let mut no_rect = note();
        no_rect["rect"] = serde_json::Value::Null;
        assert_eq!(parse_html_preview_ipc_message(add_message(no_rect)), None);
    }
}
