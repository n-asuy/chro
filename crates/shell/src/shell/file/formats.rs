use std::collections::HashSet;

use backend_protocol::DecorationStatus;

use crate::palette as p;

pub(in crate::shell) fn empty_string_set() -> &'static HashSet<String> {
    static EMPTY: std::sync::OnceLock<HashSet<String>> = std::sync::OnceLock::new();
    EMPTY.get_or_init(HashSet::new)
}

pub(in crate::shell) fn normalize_execution_path(path: &str) -> String {
    let mut normalized = path.replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    // macOS mounts /var, /tmp, and /etc as symlinks into /private, so both
    // spellings name the same location; comparisons use the short form.
    let Some(rest) = normalized.strip_prefix("/private/") else {
        return normalized;
    };
    let aliased = ["var", "tmp", "etc"]
        .iter()
        .any(|root| rest == *root || rest.starts_with(&format!("{root}/")));
    if aliased {
        format!("/{rest}")
    } else {
        normalized
    }
}

/// Fold an absolute filesystem path into a workspace root, yielding the
/// workspace-relative remainder when the path lives inside that root.
pub(in crate::shell) fn relative_to_workspace_root(path: &str, root: &str) -> Option<String> {
    let path = normalize_execution_path(path);
    let root = normalize_execution_path(root);
    if !path.starts_with('/') || !root.starts_with('/') {
        return None;
    }
    let rest = path.strip_prefix(&root)?.strip_prefix('/')?;
    (!rest.is_empty()).then(|| rest.to_string())
}

pub(in crate::shell) fn file_tree_storage_key(workspace_path: &str) -> Option<String> {
    let normalized = workspace_path
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    // The pinned renderer uses browser `btoa`, which rejects non-Latin-1
    // strings and silently skips persistence in its surrounding try/catch.
    if !normalized.is_ascii() {
        return None;
    }
    Some(format!(
        "files-tree-state-{}",
        base64_ascii(normalized.as_bytes())
    ))
}

pub(in crate::shell) fn base64_ascii(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let a = chunk[0];
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        encoded.push(ALPHABET[(a >> 2) as usize] as char);
        encoded.push(ALPHABET[(((a & 0x03) << 4) | (b >> 4)) as usize] as char);
        encoded.push(if chunk.len() > 1 {
            ALPHABET[(((b & 0x0f) << 2) | (c >> 6)) as usize] as char
        } else {
            '='
        });
        encoded.push(if chunk.len() > 2 {
            ALPHABET[(c & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    encoded
}

pub(in crate::shell) fn format_file_size(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Letter and colour of a file's change in the Files panel. The colours are
/// the Source Control panel's, so a file reads the same in both.
pub(in crate::shell) fn file_tree_decoration_presentation(
    status: DecorationStatus,
) -> (&'static str, gpui::Rgba) {
    match status {
        DecorationStatus::Added => ("A", p::added()),
        DecorationStatus::Modified => ("M", p::blue()),
        DecorationStatus::Deleted => ("D", p::deleted()),
        DecorationStatus::Renamed => ("R", p::blue()),
        DecorationStatus::Copied => ("C", p::blue()),
        DecorationStatus::TypeChange => ("T", p::blue()),
        DecorationStatus::Untracked => ("U", p::added()),
    }
}

pub(in crate::shell) fn file_extension(path: &str) -> &str {
    path.rsplit_once('.')
        .map(|(_, extension)| extension)
        .unwrap_or("")
}

pub(in crate::shell) fn is_image_path(path: &str) -> bool {
    editor_view::media_viewer_for(path) == Some(editor_view::MediaViewer::Image)
}

pub(in crate::shell) fn is_pdf_path(path: &str) -> bool {
    editor_view::media_viewer_for(path) == Some(editor_view::MediaViewer::Pdf)
}

/// Shown wherever a save failed: the text only exists in this window.
pub(in crate::shell) const fn save_failure_advice(locale: ui_core::i18n::Locale) -> &'static str {
    match locale {
        ui_core::i18n::Locale::Ja => {
            "内容が失われないよう、今すぐこのファイルをバックアップしてください。"
        }
        ui_core::i18n::Locale::En => {
            "Make a backup of the contents of this file now to avoid losing data."
        }
    }
}

pub(in crate::shell) fn save_failure_message(locale: ui_core::i18n::Locale, error: &str) -> String {
    let advice = save_failure_advice(locale);
    match locale {
        ui_core::i18n::Locale::Ja => format!(
            "保存できませんでした（{error}）。{SAVE_FAILURE_ADVICE}",
            SAVE_FAILURE_ADVICE = advice
        ),
        ui_core::i18n::Locale::En => format!(
            "Save failed: {error}. {SAVE_FAILURE_ADVICE}",
            SAVE_FAILURE_ADVICE = advice
        ),
    }
}

/// Whether an open document takes changes from disk in place.
pub(in crate::shell) fn follows_disk(resource: &crate::files_state::FileResourceKey) -> bool {
    !matches!(
        editor_view::detect_document_kind(&resource.relative_path, false),
        editor_view::DocumentKind::Excalidraw | editor_view::DocumentKind::Cbase
    )
}

pub(in crate::shell) fn parse_csv_clipboard_block(text: &str) -> Vec<Vec<String>> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let trimmed = normalized.strip_suffix('\n').unwrap_or(&normalized);
    if trimmed.is_empty() {
        return vec![vec![String::new()]];
    }
    let delimiter = if trimmed.contains('\t') { '\t' } else { ',' };
    trimmed
        .split('\n')
        .map(|row| row.split(delimiter).map(str::to_string).collect())
        .collect()
}

pub(in crate::shell) fn csv_column_label(mut column: usize) -> String {
    let mut label = String::new();
    loop {
        label.push((b'A' + (column % 26) as u8) as char);
        if column < 26 {
            break;
        }
        column = column / 26 - 1;
    }
    label.chars().rev().collect()
}

pub(in crate::shell) fn is_video_path(path: &str) -> bool {
    editor_view::media_viewer_for(path) == Some(editor_view::MediaViewer::Video)
}

pub(in crate::shell) fn is_audio_path(path: &str) -> bool {
    editor_view::media_viewer_for(path) == Some(editor_view::MediaViewer::Audio)
}

pub(in crate::shell) fn is_html_path(path: &str) -> bool {
    editor_view::detect_document_kind(path, false) == editor_view::DocumentKind::Html
}

pub(in crate::shell) fn is_markdown_path(path: &str) -> bool {
    editor_view::detect_document_kind(path, false) == editor_view::DocumentKind::Prose
}

pub(in crate::shell) fn markdown_document_title(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    let extension = file_extension(name);
    if matches!(
        extension.to_ascii_lowercase().as_str(),
        "md" | "markdown" | "mdx"
    ) {
        name.strip_suffix(&format!(".{extension}"))
            .unwrap_or(name)
            .to_string()
    } else {
        name.to_string()
    }
}

pub(in crate::shell) fn markdown_title_file_name(path: &str, title: &str) -> String {
    let title = title.trim();
    if title.rfind('.').is_some_and(|index| index > 0) {
        return title.to_string();
    }
    let extension = file_extension(path);
    let extension = if extension.is_empty() {
        "md"
    } else {
        extension
    };
    format!("{title}.{extension}")
}

pub(in crate::shell) fn is_direct_binary_view_path(path: &str) -> bool {
    editor_view::media_viewer_for(path).is_some()
}

pub(in crate::shell) fn file_error_is_unsupported_binary(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    ["binary", "unsupported", "utf-8", "utf8", "not text"]
        .iter()
        .any(|marker| error.contains(marker))
}

/// Convert a full-document search line to the offset in the displayed editor.
#[cfg(test)]
pub(in crate::shell) fn editor_reveal_offset(content: &str, line: usize, body_only: bool) -> usize {
    editor_reveal_position(content, line, 1, body_only)
}

pub(in crate::shell) fn editor_reveal_position(
    content: &str,
    line: usize,
    column: usize,
    body_only: bool,
) -> usize {
    if !body_only {
        return super::editor_protocol::line_column_utf16(content, line, column);
    }
    let body = editor_view::FrontmatterDocument::parse(content).body;
    let prefix = content.len() - body.len();
    let skipped = content[..prefix]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count();
    super::editor_protocol::line_column_utf16(&body, line.saturating_sub(skipped).max(1), column)
}

pub(in crate::shell) fn file_error_message_key(
    error: &str,
) -> Option<ui_core::i18n::TranslationKey> {
    let error = error.to_lowercase();
    if error.contains("target is not a file") {
        Some(ui_core::i18n::TranslationKey::FileSelectFile)
    } else if error.contains("path does not exist") {
        Some(ui_core::i18n::TranslationKey::FileNotFound)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn execution_path_normalization_unifies_private_prefixes() {
        assert_eq!(
            normalize_execution_path("/private/var/folders/x"),
            "/var/folders/x"
        );
        assert_eq!(normalize_execution_path("/private/tmp/work/"), "/tmp/work");
        assert_eq!(normalize_execution_path("/private/etc"), "/etc");
        assert_eq!(
            normalize_execution_path("/private/tmpfiles"),
            "/private/tmpfiles"
        );
        assert_eq!(
            normalize_execution_path("/Users/dev/repo"),
            "/Users/dev/repo"
        );
    }

    #[test]
    fn workspace_root_relativization_requires_a_component_boundary() {
        assert_eq!(
            relative_to_workspace_root(
                "/tmp/data/worktrees/a/src/main.rs",
                "/private/tmp/data/worktrees/a"
            ),
            Some("src/main.rs".to_string())
        );
        assert_eq!(
            relative_to_workspace_root(
                "/private/tmp/data/worktrees/a/src/main.rs",
                "/tmp/data/worktrees/a/"
            ),
            Some("src/main.rs".to_string())
        );
        assert_eq!(
            relative_to_workspace_root("/tmp/worktrees/ab/src.rs", "/tmp/worktrees/a"),
            None
        );
        assert_eq!(
            relative_to_workspace_root("/tmp/worktrees/a", "/tmp/worktrees/a"),
            None
        );
        assert_eq!(
            relative_to_workspace_root("relative/path.rs", "/tmp/root"),
            None
        );
        assert_eq!(
            relative_to_workspace_root("/other/place/file.rs", "/tmp/root"),
            None
        );
    }
}

#[cfg(test)]
mod integration_position_tests {
    use super::editor_reveal_position;

    #[test]
    fn conversation_columns_target_the_displayed_body_after_frontmatter() {
        let content = "---\ntitle: note\n---\nfirst\n日abc\nlast";
        assert_eq!(editor_reveal_position(content, 5, 3, true), 8);
        assert_eq!(editor_reveal_position(content, 5, 100, true), 10);
        assert_eq!(editor_reveal_position(content, 5, 3, false), 28);
    }
}
