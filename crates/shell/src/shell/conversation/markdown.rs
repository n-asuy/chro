use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use ::workspace::{PaneId, PaneLeaf, PaneNode};

use super::{attached_image_path, remote_image_source};
use crate::services::ImageMetadataState;
use crate::shell::{
    ConversationForkOriginState, ConversationInlinePiece, ConversationLink, ConversationLinkAction,
    ConversationMarkdownBlock, ConversationMarkdownImage, ResolvedLocalImage, CONTENT_MAX_WIDTH,
    CONVERSATION_BODY_FONT_SIZE, CONVERSATION_TABLE_CELL_PADDING_X,
};
use domain_rules::prompt_markup::parse_context_from_content;

pub(in crate::shell) fn conversation_fork_origin_state(
    refs: &[backend_protocol::TaskContextRef],
) -> Option<ConversationForkOriginState> {
    refs.iter().find_map(|reference| {
        if reference.kind != "fork" {
            return None;
        }
        let source_task_id = reference.target_task_id?;
        let anchor_run_id = reference
            .metadata_json
            .as_deref()
            .and_then(|metadata| serde_json::from_str::<serde_json::Value>(metadata).ok())
            .and_then(|metadata| metadata.get("run_id")?.as_str()?.parse().ok());
        Some(ConversationForkOriginState {
            source_task_id,
            anchor_run_id,
            mode: reference.mode.clone(),
            label: reference.label.clone(),
        })
    })
}

pub(in crate::shell) fn normalize_conversation_chapter_headings(content: &str) -> String {
    content
        .split('\n')
        .map(|line| {
            let trimmed = line.trim().trim_end_matches('\r');
            if trimmed.starts_with('#') {
                return line.to_string();
            }
            let Some(rest) = trimmed.strip_prefix('第') else {
                return line.to_string();
            };
            let digit_bytes = rest
                .char_indices()
                .take_while(|(_, ch)| ch.is_ascii_digit() || ('０'..='９').contains(ch))
                .map(|(index, ch)| index + ch.len_utf8())
                .last()
                .unwrap_or(0);
            if digit_bytes == 0 {
                return line.to_string();
            }
            let Some(after_chapter) = rest[digit_bytes..].strip_prefix('章') else {
                return line.to_string();
            };
            if !after_chapter.is_empty()
                && !after_chapter
                    .chars()
                    .next()
                    .is_some_and(char::is_whitespace)
            {
                return line.to_string();
            }
            format!("### {trimmed}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(in crate::shell) fn conversation_inline_pieces(source: &str) -> Vec<ConversationInlinePiece> {
    super::gfm::inline_pieces(source)
}

/// Floor for a Markdown table column, padding included. Narrower columns are
/// unreadable, and a table whose columns all sit at the floor scrolls
/// horizontally instead of shrinking further.
pub(in crate::shell) const TABLE_COLUMN_MIN_WIDTH: f32 = 160.0;

/// Horizontal padding a message row keeps around its body. Everything in the
/// transcript hangs off this one inset: prose, work-section lines, and the
/// terminal cards under them all start here.
pub(in crate::shell) const CONVERSATION_MESSAGE_PADDING_X: f32 = 13.0;

/// The same inset for a bordered card, whose hairline already eats one pixel
/// of it, so a card's text lands on the prose column exactly.
pub(in crate::shell) const CONVERSATION_CARD_PADDING_X: f32 = CONVERSATION_MESSAGE_PADDING_X - 1.0;

/// Widest a message's Markdown column gets: the centered content column, minus
/// the message row's own padding.
pub(in crate::shell) const MARKDOWN_MAX_WIDTH: f32 =
    CONTENT_MAX_WIDTH - CONVERSATION_MESSAGE_PADDING_X * 2.0;

/// Width a message's Markdown is laid out in, given the conversation list's
/// viewport width. Rows are centered and capped at the content column, so a
/// wide window stops widening the text; a narrow one keeps shrinking it.
///
/// A row spans the viewport itself: the list hands each row its full width and
/// paints it at its own left edge, so the only inset between the viewport and
/// the Markdown is the message row's own padding. Subtracting anything else
/// lays a table out narrower than the prose beside it.
pub(in crate::shell) fn conversation_markdown_width(list_viewport_width: f32) -> f32 {
    if list_viewport_width <= 0.0 {
        // Not laid out yet: assume the widest column rather than the narrowest.
        return MARKDOWN_MAX_WIDTH;
    }
    let inset = CONVERSATION_MESSAGE_PADDING_X * 2.0;
    (list_viewport_width - inset).clamp(TABLE_COLUMN_MIN_WIDTH, MARKDOWN_MAX_WIDTH)
}

fn conversation_table_separator(line: &str) -> bool {
    line.contains('|')
        && parser::table_cells(line).iter().all(|cell| {
            let cell = cell.trim().trim_matches(':');
            !cell.is_empty() && cell.chars().all(|character| character == '-')
        })
}

/// Cells of every non-separator row of a table block, in row order.
pub(in crate::shell) fn conversation_table_rows(
    content: &str,
    lines: &[parser::ParsedLine],
    line_indices: &[usize],
) -> Vec<Vec<String>> {
    line_indices
        .iter()
        .filter_map(|line_index| {
            let line = lines.get(*line_index)?;
            let source = &content[line.line_range.clone()];
            if !source.contains('|') {
                return None;
            }
            (!conversation_table_separator(source)).then(|| parser::table_cells(source))
        })
        .collect()
}

/// Where a column's cells sit in their width, read from the block's `:---:`
/// separator row. A column with no spec reads as start-aligned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::shell) enum ConversationTableAlign {
    Start,
    Center,
    End,
}

/// Per-column alignment for a table block.
pub(in crate::shell) fn conversation_table_aligns(
    content: &str,
    lines: &[parser::ParsedLine],
    line_indices: &[usize],
) -> Vec<ConversationTableAlign> {
    line_indices
        .iter()
        .filter_map(|line_index| {
            let source = &content[lines.get(*line_index)?.line_range.clone()];
            conversation_table_separator(source).then(|| parser::table_cells(source))
        })
        .next()
        .unwrap_or_default()
        .iter()
        .map(|spec| {
            let spec = spec.trim();
            match (spec.starts_with(':'), spec.ends_with(':')) {
                (true, true) => ConversationTableAlign::Center,
                (false, true) => ConversationTableAlign::End,
                _ => ConversationTableAlign::Start,
            }
        })
        .collect()
}

/// Column widths for a table block, fitted to `available_width`. `None` when
/// the block holds no cells.
///
/// Columns are sized from their widest cell and then stretched or shrunk so the
/// table spans the Markdown column exactly: a narrow table fills the width
/// instead of huddling on the left, and a wide table wraps its text-heavy
/// columns instead of forcing every column down to the same sliver. No column
/// drops below [`TABLE_COLUMN_MIN_WIDTH`]; when even the floors overflow, the
/// widths stay at the floor and the caller's container scrolls.
pub(in crate::shell) fn conversation_table_columns(
    rows: &[Vec<String>],
    available_width: f32,
) -> Option<Vec<f32>> {
    let natural = conversation_table_natural_columns(rows);
    (!natural.is_empty()).then(|| fit_conversation_table_columns(&natural, available_width))
}

/// Width each column needs to hold its widest cell on one line, cell padding
/// included. The header row is measured as bold.
pub(in crate::shell) fn conversation_table_natural_columns(rows: &[Vec<String>]) -> Vec<f32> {
    let mut columns: Vec<f32> = Vec::new();
    for (row, cells) in rows.iter().enumerate() {
        if columns.len() < cells.len() {
            columns.resize(cells.len(), TABLE_COLUMN_MIN_WIDTH);
        }
        for (column, cell) in cells.iter().enumerate() {
            let width = conversation_table_cell_width(cell, row == 0)
                + CONVERSATION_TABLE_CELL_PADDING_X * 2.0;
            columns[column] = columns[column].max(width.ceil());
        }
    }
    columns
}

/// Scale `natural` column widths to span `available_width`.
///
/// A table that overflows takes the whole deficit off its widest column until
/// that column is no wider than the next one, and only then off both together.
/// Shrinking every column in proportion to its surplus instead would wrap a
/// short label column that had room to spare, to buy width for a prose column
/// that is going to wrap regardless. No column falls below the floor.
fn fit_conversation_table_columns(natural: &[f32], available_width: f32) -> Vec<f32> {
    let mut columns = natural
        .iter()
        .map(|width| width.max(TABLE_COLUMN_MIN_WIDTH))
        .collect::<Vec<_>>();
    let total = columns.iter().sum::<f32>();
    if available_width <= 0.0 || total <= 0.0 || (total - available_width).abs() < 0.5 {
        return columns;
    }
    if total < available_width {
        let scale = available_width / total;
        return columns.iter().map(|width| width * scale).collect();
    }
    // Level the widest columns down to a common ceiling, found by bisection:
    // the whole table shrinks by capping every column at one width.
    let mut low = TABLE_COLUMN_MIN_WIDTH;
    let mut high = columns.iter().copied().fold(0.0_f32, f32::max);
    let capped_total = |cap: f32| -> f32 {
        columns
            .iter()
            .map(|width| width.min(cap).max(TABLE_COLUMN_MIN_WIDTH))
            .sum()
    };
    if capped_total(low) >= available_width {
        return columns
            .iter()
            .map(|width| width.min(low).max(TABLE_COLUMN_MIN_WIDTH))
            .collect();
    }
    for _ in 0..40 {
        let mid = (low + high) / 2.0;
        if capped_total(mid) > available_width {
            high = mid;
        } else {
            low = mid;
        }
    }
    for width in &mut columns {
        *width = width.min(low).max(TABLE_COLUMN_MIN_WIDTH);
    }
    columns
}

/// Estimated rendered width of one table cell's text, padding excluded.
///
/// Markdown rows are built without a window handle, so the cell is measured by
/// summing per-character advances rather than by shaping it: proportional
/// advances for Latin text and a full em for the characters that occupy a full
/// square, which is what makes a CJK-heavy column claim the width it needs.
fn conversation_table_cell_width(cell: &str, header: bool) -> f32 {
    let width = cell.chars().map(conversation_table_char_width).sum::<f32>();
    // Header cells are bold, so they shape a little wider at the same size.
    if header {
        width * 1.06
    } else {
        width
    }
}

fn conversation_table_char_width(ch: char) -> f32 {
    const SIZE: f32 = CONVERSATION_BODY_FONT_SIZE;
    if ch.is_ascii_whitespace() {
        return SIZE * 0.35;
    }
    if ch.is_ascii_punctuation() {
        return match ch {
            '*' | '|' | '.' | ',' | ':' | ';' | '!' | '\'' | '"' | '`' => SIZE * 0.35,
            '-' | '_' | '/' | '\\' | '(' | ')' | '[' | ']' => SIZE * 0.45,
            _ => SIZE * 0.55,
        };
    }
    if ch.is_ascii_uppercase() {
        return SIZE * 0.68;
    }
    if ch.is_ascii_alphanumeric() {
        return SIZE * 0.58;
    }
    if is_full_width_char(ch) {
        SIZE
    } else {
        SIZE * 0.62
    }
}

/// Characters drawn on a full em square (CJK ideographs, kana, Hangul and the
/// full-width forms), which shape about twice as wide as Latin text.
fn is_full_width_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x115f
            | 0x2329..=0x232a
            | 0x2e80..=0xa4cf
            | 0xac00..=0xd7a3
            | 0xf900..=0xfaff
            | 0xfe10..=0xfe19
            | 0xfe30..=0xfe6f
            | 0xff00..=0xff60
            | 0xffe0..=0xffe6
    )
}

pub(in crate::shell) fn preserve_code_line_whitespace(line: &str) -> String {
    let mut output = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    let mut at_start = true;
    while let Some(ch) = chars.next() {
        if ch == '\t' {
            output.push_str("\u{a0}\u{a0}\u{a0}\u{a0}");
            at_start = false;
            continue;
        }
        if ch != ' ' {
            output.push(ch);
            at_start = false;
            continue;
        }
        let mut count = 1;
        while chars.peek() == Some(&' ') {
            chars.next();
            count += 1;
        }
        let at_end = chars.peek().is_none();
        if at_start || at_end {
            output.extend(std::iter::repeat_n('\u{a0}', count));
        } else if count == 1 {
            output.push(' ');
        } else {
            output.extend(std::iter::repeat_n('\u{a0}', count - 1));
            output.push(' ');
        }
        at_start = false;
    }
    output
}

pub(in crate::shell) fn conversation_inline_plain_text(source: &str) -> String {
    conversation_inline_pieces(source)
        .into_iter()
        .filter_map(|piece| match piece {
            ConversationInlinePiece::Text(text) => Some(text.text),
            ConversationInlinePiece::Image { .. } => None,
        })
        .collect()
}

pub(in crate::shell) fn conversation_markdown_plain_text(content: &str) -> String {
    let content = super::gfm::prepare_source(&normalize_conversation_chapter_headings(content));
    let document = parser::parse_vault_document(&content);
    let line_source = |index: usize| {
        document
            .lines
            .get(index)
            .and_then(|line| content.get(line.line_range.clone()))
            .unwrap_or_default()
    };
    conversation_markdown_blocks(&content, &document.lines)
        .into_iter()
        .filter_map(|block| {
            let text = match block {
                ConversationMarkdownBlock::Paragraph(source)
                | ConversationMarkdownBlock::Footnote { source, .. }
                | ConversationMarkdownBlock::Heading { source, .. } => {
                    conversation_inline_plain_text(&source)
                }
                ConversationMarkdownBlock::Quote(line_indices) => conversation_inline_plain_text(
                    &conversation_quote_source(&content, &document.lines, &line_indices),
                ),
                ConversationMarkdownBlock::Code { language, body } => {
                    if language.eq_ignore_ascii_case("mermaid") {
                        String::new()
                    } else {
                        body
                    }
                }
                ConversationMarkdownBlock::List(line_indices) => line_indices
                    .into_iter()
                    .map(|index| conversation_inline_plain_text(line_source(index)))
                    .filter(|line| !line.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
                ConversationMarkdownBlock::Table(line_indices) => line_indices
                    .into_iter()
                    .map(line_source)
                    .filter(|line| !conversation_table_separator(line))
                    .map(|line| {
                        parser::table_cells(line)
                            .into_iter()
                            .map(|cell| conversation_inline_plain_text(&cell))
                            .collect::<Vec<_>>()
                            .join("\t")
                    })
                    .filter(|line| !line.trim().is_empty())
                    .collect::<Vec<_>>()
                    .join("\n"),
                ConversationMarkdownBlock::Image(_) | ConversationMarkdownBlock::HorizontalRule => {
                    String::new()
                }
            };
            (!text.trim().is_empty()).then(|| text.trim().to_string())
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(in crate::shell) fn conversation_markdown_blocks(
    content: &str,
    lines: &[parser::ParsedLine],
) -> Vec<ConversationMarkdownBlock> {
    super::gfm::blocks(content, lines)
}

pub(in crate::shell) fn conversation_quote_source(
    content: &str,
    lines: &[parser::ParsedLine],
    line_indices: &[usize],
) -> String {
    line_indices
        .iter()
        .filter_map(|index| lines.get(*index))
        .filter_map(|line| content.get(line.line_range.clone()))
        .map(|line| {
            let mut body = line.trim_start();
            if let Some(rest) = body.strip_prefix('>') {
                body = rest.strip_prefix(' ').unwrap_or(rest);
            }
            body
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decode only the path. A local URL must have an empty or localhost
/// authority, and decoding must never turn it into a network path.
pub(super) fn local_path(value: &str) -> Option<String> {
    let mut path = value.trim();
    let file_url = path
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("file://"));
    if file_url {
        let rest = &path[7..];
        let slash = rest.find('/')?;
        if slash != 0 && !rest[..slash].eq_ignore_ascii_case("localhost") {
            return None;
        }
        path = &rest[slash..];
        if path.contains(['?', '#']) {
            return None;
        }
    }
    let decoded = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .unwrap_or_else(|_| path.into());
    let mut path = decoded.trim();
    if file_url {
        if path[1..].starts_with(['/', '\\']) {
            return None;
        }
        if matches!(path.as_bytes(), [b'/', drive, b':', b'/', ..] if drive.is_ascii_alphabetic()) {
            path = &path[1..];
        }
    }
    (!path.is_empty()
        && !path.chars().any(char::is_control)
        && !has_unsupported_conversation_link_scheme(path))
    .then(|| path.to_owned())
}

/// Explicit images want the file itself, without a source location.
pub(in crate::shell) fn normalize_conversation_file_path_href(value: &str) -> String {
    local_reference(value, false).unwrap_or_default()
}

pub(super) fn conversation_file_target(value: &str) -> Option<String> {
    local_reference(value, true)
}

fn local_reference(value: &str, with_position: bool) -> Option<String> {
    let value = value.trim();
    let position = bare_file_position(value);
    let mut target = local_path(position.map_or(value, |(path, _, _)| path))?;
    // Do not mistake a numeric scheme payload for an extensionless file and line.
    if position.is_some() && reserved_scheme(&target) {
        return None;
    }
    if !with_position {
        return Some(target);
    }
    if !is_file_candidate(&target) {
        return None;
    }
    if let Some((_, line, column)) = position {
        target.push(':');
        target.push_str(line);
        if let Some(column) = column {
            target.push(':');
            target.push_str(column);
        }
    }
    Some(target)
}

pub(in crate::shell) fn conversation_links(
    document: &parser::VaultDocument,
    content: &str,
) -> Vec<ConversationLink> {
    use parser::{LineKind, LinkTargetSyntax, SpanKind};

    let mut links = document
        .non_embed_links()
        .filter_map(|link| {
            let source = content.get(link.range.clone()).unwrap_or_default();
            let target_source = content
                .get(link.target_range.clone())
                .unwrap_or(link.target.as_str());
            let is_wikilink = source.starts_with("[[") || source.starts_with("![[");
            let action = match &link.target_syntax {
                LinkTargetSyntax::VaultUri(_) => return None,
                LinkTargetSyntax::NoteOrFile { raw, .. } if is_wikilink => {
                    ConversationLinkAction::File(local_path(raw)?)
                }
                syntax => {
                    let href = match syntax {
                        LinkTargetSyntax::ExternalUrl(url) => url.as_str(),
                        _ => target_source,
                    };
                    safe_external_url(href)
                        .map(ConversationLinkAction::External)
                        .or_else(|| {
                            conversation_file_target(href).map(ConversationLinkAction::File)
                        })?
                }
            };
            let hit_range = link
                .display_range
                .clone()
                .unwrap_or_else(|| link.target_range.clone());
            (!hit_range.is_empty()).then_some(ConversationLink { hit_range, action })
        })
        .collect::<Vec<_>>();
    for line in &document.lines {
        if matches!(
            line.line_kind,
            LineKind::FenceOpen | LineKind::FenceBody | LineKind::FenceClose
        ) {
            continue;
        }
        for span in &line.spans {
            if span.kind == SpanKind::CodeText {
                let Some(value) = content.get(span.range.clone()).map(str::trim) else {
                    continue;
                };
                if let Some(url) = safe_external_url(value) {
                    links.push(ConversationLink {
                        hit_range: span.range.clone(),
                        action: ConversationLinkAction::External(url),
                    });
                } else if let Some(path) = conversation_file_target(value) {
                    links.push(ConversationLink {
                        hit_range: span.range.clone(),
                        action: ConversationLinkAction::File(path),
                    });
                }
                continue;
            }
            if !span_carries_prose(span.kind) {
                continue;
            }
            let Some(value) = content.get(span.range.clone()) else {
                continue;
            };
            links.extend(bare_prose_links(value, span.range.start));
        }
    }
    links
}

/// Spans whose source is ordinary prose, where a bare web address or email
/// address is written out rather than wrapped in link syntax.
pub(super) fn span_carries_prose(kind: parser::SpanKind) -> bool {
    use parser::SpanKind;
    matches!(
        kind,
        SpanKind::Plain
            | SpanKind::HeadingText { .. }
            | SpanKind::QuoteText
            | SpanKind::BoldText
            | SpanKind::ItalicText
            | SpanKind::StrikeText
            | SpanKind::HighlightText
            | SpanKind::TemplateText
    )
}

/// Keep external addresses intact even when their paths look like local files.
/// File tokens also allow Windows separators and Japanese range punctuation
/// separates adjacent filenames.
pub(super) fn bare_prose_links(text: &str, base: usize) -> Vec<ConversationLink> {
    let mut links = bare_external_links(text, base);
    let external_count = links.len();
    let mut start = 0;
    for (end, separator) in text
        .match_indices(|ch| ch != '\\' && ends_bare_address(ch))
        .chain(std::iter::once((text.len(), "")))
    {
        let token = text[start..end].trim_start_matches(['(', '[', '\'']);
        start = end + separator.len();
        let begin = base + end - token.len();
        if token.len() > 2048 || !token.contains(['.', '/', '\\', ':', '#']) {
            continue;
        }
        let candidate = trim_bare_address_tail(token);
        let hit_range = begin..begin + candidate.len();
        let external = &links[..external_count];
        let next = external.partition_point(|link| link.hit_range.end <= begin);
        if external
            .get(next)
            .is_some_and(|link| ranges_overlap(&link.hit_range, &hit_range))
        {
            continue;
        }
        if let Some(path) = bare_file_target(candidate) {
            links.push(ConversationLink {
                hit_range,
                action: ConversationLinkAction::File(path),
            });
        }
    }
    if external_count > 0 && links.len() > external_count {
        links.sort_unstable_by_key(|link| link.hit_range.start);
    }
    links
}

fn decimal(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

/// The probe understands :line[:column]. Keep the entire range clickable
/// while opening its start, including for GitHub-style fragments.
fn bare_file_position(value: &str) -> Option<(&str, &str, Option<&str>)> {
    fn position(value: &str, separator: char) -> Option<(&str, Option<&str>)> {
        let (line, column) = match value.split_once(separator) {
            Some((line, column)) if decimal(column) => (line, Some(column)),
            _ => (value, None),
        };
        decimal(line).then_some((line, column))
    }

    if let Some((path, fragment)) = value.rsplit_once("#L") {
        let start = match fragment.split_once("-L") {
            Some((start, end)) => {
                position(end, 'C')?;
                start
            }
            None => fragment,
        };
        let (line, column) = position(start, 'C')?;
        return Some((path, line, column));
    }
    let start = match value.rsplit_once('-') {
        Some((start, end))
            if start.rsplit_once(':').is_some_and(|(_, n)| decimal(n))
                && position(end, ':').is_some() =>
        {
            start
        }
        _ => value,
    };
    let (head, last) = start.rsplit_once(':')?;
    if !decimal(last) {
        return None;
    }
    match head.rsplit_once(':') {
        Some((path, line)) if decimal(line) => Some((path, line, Some(last))),
        _ => Some((head, last, None)),
    }
}

fn bare_file_target(value: &str) -> Option<String> {
    if value.len() > 512
        || [
            "www.",
            "tel:",
            "mailto:",
            "data:audio/",
            "data:image/",
            "data:video/",
        ]
        .iter()
        .any(|prefix| {
            value
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
        })
    {
        return None;
    }
    // A timestamp's date and hour can look like a filename with a position.
    if value.as_bytes().get(10) == Some(&b'T')
        && (chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.f").is_ok()
            || chrono::DateTime::parse_from_rfc3339(value).is_ok())
    {
        return None;
    }
    if value.contains(['/', '\\']) || bare_file_position(value).is_some() {
        return conversation_file_target(value);
    }
    let (stem, ext) = value.rsplit_once('.')?;
    // Calls (including foo.bar(...) and foo.bar()) cannot have a plain
    // extension. Numeric suffixes and mixed-case member names are prose.
    if stem.is_empty()
        || ext.is_empty()
        || decimal(ext)
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || (ext.bytes().any(|b| b.is_ascii_lowercase())
            && ext.bytes().skip(1).any(|b| b.is_ascii_uppercase()))
        || !safe_conversation_file_path(value)
    {
        return None;
    }
    const KNOWN: &str = "
        7zipx accdb asarpack asciidoc backup backupdb bundle ccproj cdrdao code-workspace
        config debugin deploy design docbook dockerfile dockerignore editorconfig eslintignore
        gitattributes gitignore gitkeep gradle graphqls ignore ipynb keychain keynote licensee
        lockfile markdown markup matlab mkdocs models module msstyle notebook npmignore output
        packageinfo parquet pickle plistx policy postcssrc prettierignore projectfile python
        readme review robots schema search series settingsjson shader sqlite sqlite3 storyboard
        styles system target terraform update vertex webapp webdoc webpackrc widget workspace
        xcodeproj yarnlock";
    (ext.len() <= 4
        || KNOWN
            .split_ascii_whitespace()
            .any(|s| ext.eq_ignore_ascii_case(s)))
    .then_some(())?;
    local_path(value)
}

/// Addresses written out in prose — `https://…`, `www.…`, `user@host.tld` —
/// are links even without link syntax around them, the way the original's
/// GitHub-flavored pipeline treats them. `base` shifts the returned ranges
/// back onto the whole document, since `text` is one span's slice.
pub(in crate::shell) fn bare_external_links(text: &str, base: usize) -> Vec<ConversationLink> {
    let mut links = Vec::new();
    let mut token_start = 0;
    for (index, character) in text
        .char_indices()
        .chain(std::iter::once((text.len(), ' ')))
    {
        if !ends_bare_address(character) {
            continue;
        }
        if let Some((range, url)) = bare_address_in(text, token_start..index) {
            links.push(ConversationLink {
                hit_range: base + range.start..base + range.end,
                action: ConversationLinkAction::External(url),
            });
        }
        token_start = index + character.len_utf8();
    }
    links
}

/// The first address inside one whitespace-delimited token, if any. The token
/// may still carry opening punctuation (`(https://…`), so every boundary
/// inside it is a candidate start.
fn bare_address_in(text: &str, token: Range<usize>) -> Option<(Range<usize>, String)> {
    const MAX_TOKEN_BYTES: usize = 2048;
    let source = text.get(token.clone())?;
    if source.is_empty() || source.len() > MAX_TOKEN_BYTES {
        return None;
    }
    for (offset, _) in source.char_indices() {
        let preceding = text[..token.start + offset].chars().next_back();
        if !can_open_bare_address(preceding) {
            continue;
        }
        let candidate = trim_bare_address_tail(&source[offset..]);
        let Some(url) = bare_address_target(candidate) else {
            continue;
        };
        let start = token.start + offset;
        return Some((start..start + candidate.len(), url));
    }
    None
}

/// Characters that never sit inside a written-out address, including the
/// Japanese punctuation that closes one without a space.
fn ends_bare_address(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '<' | '>'
                | '"'
                | '`'
                | '|'
                | '\\'
                | '^'
                | '{'
                | '}'
                | '（'
                | '）'
                | '「'
                | '」'
                | '『'
                | '』'
                | '【'
                | '】'
                | '〈'
                | '〉'
                | '《'
                | '》'
                | '、'
                | '。'
                | '，'
                | '．'
                | '！'
                | '？'
                | '：'
                | '；'
                | '…'
                | '・'
                | '〜'
                | '～'
        )
}

/// An address starts at a word boundary, so the tail of a longer token is not
/// mistaken for one. Only ASCII blocks a start: Japanese prose runs straight
/// into the address it introduces.
fn can_open_bare_address(preceding: Option<char>) -> bool {
    preceding.is_none_or(|character| {
        !character.is_ascii_alphanumeric()
            && !matches!(character, '/' | '@' | '.' | ':' | '+' | '%' | '_' | '-')
    })
}

/// Sentence punctuation that trails an address belongs to the sentence. A
/// closing parenthesis only trails when the address does not open it.
fn trim_bare_address_tail(candidate: &str) -> &str {
    const TRAILING: &[char] = &[
        '.', ',', ';', ':', '!', '?', '*', '_', '~', '\'', '"', ']', '}', '>',
    ];
    let mut end = candidate.len();
    loop {
        let trimmed = candidate[..end].trim_end_matches(TRAILING);
        if trimmed.len() < end {
            end = trimmed.len();
            continue;
        }
        if trimmed.ends_with(')') && trimmed.matches(')').count() > trimmed.matches('(').count() {
            end -= 1;
            continue;
        }
        return trimmed;
    }
}

/// What a written-out address opens. Scheme-less hosts stay plain prose here:
/// only the forms a reader recognizes as an address on sight become links.
fn bare_address_target(candidate: &str) -> Option<String> {
    let opens_web_address = ["http://", "https://", "www."].iter().any(|prefix| {
        candidate.len() > prefix.len()
            && candidate
                .get(..prefix.len())
                .is_some_and(|opening| opening.eq_ignore_ascii_case(prefix))
    });
    if opens_web_address {
        return safe_external_url(candidate);
    }
    if let Some(address) = candidate
        .get(..7)
        .filter(|prefix| prefix.eq_ignore_ascii_case("mailto:"))
        .and_then(|_| candidate.get(7..))
    {
        return looks_like_email_address(address).then(|| candidate.to_owned());
    }
    looks_like_email_address(candidate).then(|| format!("mailto:{candidate}"))
}

fn looks_like_email_address(value: &str) -> bool {
    let Some((local, domain)) = value.split_once('@') else {
        return false;
    };
    if local.is_empty()
        || !local.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_' | '+')
        })
    {
        return false;
    }
    let mut labels = domain.split('.');
    let Some(host) = labels.next() else {
        return false;
    };
    let remaining = labels.collect::<Vec<_>>();
    let valid_label = |label: &&str| {
        !label.is_empty()
            && label.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
            })
    };
    let Some(tld) = remaining.last() else {
        return false;
    };
    valid_label(&host)
        && remaining.iter().all(valid_label)
        && tld.len() >= 2
        && tld.chars().all(|character| character.is_ascii_alphabetic())
}

pub(in crate::shell) fn safe_external_url(value: &str) -> Option<String> {
    if looks_like_line_column_autolink(value.trim()) {
        return None;
    }
    ui_core::external_url::ExternalUrl::parse(value)
        .ok()
        .map(ui_core::external_url::ExternalUrl::into_string)
        .or_else(|| resolve_scheme_less_web_url(value))
}

fn resolve_scheme_less_web_url(value: &str) -> Option<String> {
    const WEB_TLDS: &[&str] = &[
        "com", "net", "org", "edu", "gov", "int", "info", "biz", "io", "ai", "dev", "app", "co",
        "cloud", "page", "site", "tech", "xyz", "blog", "wiki", "news", "live", "chat", "email",
        "link", "shop", "store", "studio", "design", "space", "world", "media", "systems", "tools",
        "me", "tv", "cc", "gg", "fm", "ly", "jp", "us", "uk", "ca", "au", "nz", "de", "fr", "it",
        "es", "nl", "be", "ch", "at", "se", "fi", "dk", "ie", "pt", "cz", "gr", "il", "tr", "ru",
        "cn", "kr", "tw", "hk", "sg", "in", "id", "th", "vn", "ph", "br", "mx", "za",
    ];

    let value = value.trim();
    if value.is_empty()
        || value.len() > 512
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, '`' | '\'' | '"' | '<' | '>' | '\\'))
        || value.starts_with(['/', '.', '~', '#'])
        || value
            .split(['/', '?', '#'])
            .next()
            .is_some_and(|host| host.contains(':'))
    {
        return None;
    }
    let host = value.split(['/', '?', '#']).next()?;
    let mut labels = host.split('.');
    let first = labels.next()?;
    let remaining = labels.collect::<Vec<_>>();
    if first.is_empty() || remaining.is_empty() {
        return None;
    }
    let valid_label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
    };
    if !valid_label(first) || !remaining.iter().all(|label| valid_label(label)) {
        return None;
    }
    let tld = remaining.last()?.to_ascii_lowercase();
    WEB_TLDS
        .contains(&tld.as_str())
        .then(|| format!("https://{value}"))
}

pub(in crate::shell) fn looks_like_line_column_autolink(value: &str) -> bool {
    let Some((prefix, suffix)) = value.rsplit_once(':') else {
        return false;
    };
    if prefix.is_empty() || !suffix.chars().all(|ch| ch.is_ascii_digit()) {
        return false;
    }
    let prefix = prefix
        .rsplit_once(':')
        .filter(|(_, column)| column.chars().all(|ch| ch.is_ascii_digit()))
        .map_or(prefix, |(path, _)| path);
    prefix
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphabetic())
        && prefix
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '+' | '.' | '-'))
}

fn safe_conversation_file_path(value: &str) -> bool {
    !(value.is_empty()
        || value.len() > 512
        || value
            .chars()
            .any(|ch| matches!(ch, '\n' | '\r' | '\t' | '`' | '\'' | '"' | '<' | '>'))
        || value.chars().filter(|ch| *ch == ' ').count() > 3
        || value.contains("://")
        || value.starts_with('#')
        || matches!(value, "/" | "//")
        || has_unsupported_conversation_link_scheme(value))
}

pub(in crate::shell) fn looks_like_conversation_file_path(value: &str) -> bool {
    conversation_file_target(value).is_some()
}

pub(super) fn is_file_candidate(value: &str) -> bool {
    if !safe_conversation_file_path(value) {
        return false;
    }
    if value.contains('/') || value.contains('\\') {
        return value
            .chars()
            .any(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'));
    }
    let without_position = strip_file_line_column_suffix(value);
    // Candidates are still verified by the scoped filesystem probe before
    // becoming links, so extensionless names need no special extension table.
    if without_position
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
    {
        return true;
    }
    without_position
        .rsplit_once('.')
        .is_some_and(|(_, extension)| {
            (1..=12).contains(&extension.len())
                && extension.chars().all(|ch| ch.is_ascii_alphanumeric())
        })
}

fn reserved_scheme(name: &str) -> bool {
    [
        "javascript",
        "data",
        "file",
        "http",
        "https",
        "tel",
        "mailto",
    ]
    .iter()
    .any(|scheme| name.eq_ignore_ascii_case(scheme))
}

pub(in crate::shell) fn has_unsupported_conversation_link_scheme(value: &str) -> bool {
    if !value.contains(':') {
        return false;
    }
    let value = strip_file_line_column_suffix(value);
    if reserved_scheme(&value) {
        return true;
    }
    let Some(colon) = value.find(':') else {
        return false;
    };
    if colon == 1
        && value
            .as_bytes()
            .get(2)
            .is_some_and(|byte| matches!(byte, b'/' | b'\\'))
    {
        return false;
    }
    let scheme = &value[..colon];
    scheme
        .chars()
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
}

pub(in crate::shell) fn conversation_file_position(value: &str) -> (Option<usize>, Option<usize>) {
    let path = strip_file_line_column_suffix(value);
    let mut parts = value[path.len()..].split(':').skip(1);
    (
        parts.next().and_then(|part| part.parse().ok()),
        parts.next().and_then(|part| part.parse().ok()),
    )
}

pub(in crate::shell) fn strip_file_line_column_suffix(value: &str) -> String {
    let value = value.trim();
    let mut end = value.len();
    for _ in 0..2 {
        let Some(separator) = value[..end].rfind(':') else {
            break;
        };
        let suffix = &value[separator + 1..end];
        if suffix.is_empty() || !suffix.chars().all(|ch| ch.is_ascii_digit()) {
            break;
        }
        end = separator;
    }
    value[..end].to_string()
}

pub(in crate::shell) fn stable_text_hash(value: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

pub(in crate::shell) fn ranges_overlap(left: &Range<usize>, right: &Range<usize>) -> bool {
    left.start < right.end && right.start < left.end
}

pub(in crate::shell) fn range_contains_click(range: &Range<usize>, byte: usize) -> bool {
    range.start <= byte && byte <= range.end
}

pub(in crate::shell) fn conversation_nav_label(content: &str) -> String {
    let parsed = parse_context_from_content(content);
    parsed
        .text
        .lines()
        .find(|line| !line.trim().is_empty())
        .map(|line| {
            // A prompt that opens with a heading is labelled by its text.
            let line = line.trim();
            let heading = line.trim_start_matches('#');
            let line = if heading.len() < line.len() && heading.starts_with(' ') {
                heading.trim()
            } else {
                line
            };
            conversation_inline_plain_text(line)
        })
        .filter(|line| !line.trim().is_empty())
        .unwrap_or_else(|| content.trim().to_string())
}

/// The opening of an answer as plain text, one line per block, for previews
/// that show only a couple of lines. Only the head of a long answer is parsed.
pub(in crate::shell) fn conversation_reply_preview(content: &str) -> String {
    const SOURCE_LIMIT: usize = 2_000;
    let end = (0..=SOURCE_LIMIT.min(content.len()))
        .rev()
        .find(|index| content.is_char_boundary(*index))
        .unwrap_or_default();
    conversation_markdown_plain_text(&content[..end])
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(in crate::shell) fn resolve_markdown_image_urls(
    content: &str,
    metadata: &HashMap<String, ImageMetadataState>,
) -> String {
    let parsed = parse_context_from_content(content);
    let mut resolved = content.to_string();
    for image_entry in parsed.image_entries {
        let Some(ImageMetadataState::Ready(image_metadata)) =
            attached_image_path(&image_entry.path).and_then(|path| metadata.get(&path))
        else {
            continue;
        };
        let Some(proxy_url) = image_metadata
            .exists
            .then_some(image_metadata.proxy_url.as_deref())
            .flatten()
        else {
            continue;
        };
        resolved = resolved.replace(
            &format!("![{}]({})", image_entry.name, image_entry.path),
            &format!("![{}]({proxy_url})", image_entry.name),
        );
    }
    resolved
}

/// How a Markdown image renders: an attachment as a thumbnail from its image
/// metadata, anything else as content loaded from the web or, for a local
/// path, from `local` once the server has resolved it.
pub(in crate::shell) fn conversation_markdown_image_state(
    url: &str,
    alt: &str,
    metadata: &HashMap<String, ImageMetadataState>,
    local: ResolvedLocalImage,
) -> ConversationMarkdownImage {
    fn shortened_label(value: &str) -> String {
        const MAX_CHARS: usize = 24;
        let file_name = value
            .rsplit(['/', '\\'])
            .next()
            .filter(|value| !value.is_empty())
            .unwrap_or(value);
        if file_name.chars().count() <= MAX_CHARS {
            return file_name.to_string();
        }
        let mut label = file_name
            .chars()
            .take(MAX_CHARS.saturating_sub(3))
            .collect::<String>();
        label.push_str("...");
        label
    }

    let fallback_label = shortened_label(if alt.trim().is_empty() { url } else { alt });
    if remote_image_source(url).is_none() && normalize_conversation_file_path_href(url).is_empty() {
        return ConversationMarkdownImage::Missing {
            label: fallback_label,
        };
    }
    let attachment = attached_image_path(url);
    let state = match &attachment {
        Some(path) => metadata.get(path),
        // A user message whose attachments were rewritten to their proxy URL.
        None => metadata.values().find(|state| {
            matches!(
                state,
                ImageMetadataState::Ready(image)
                    if image.proxy_url.as_deref() == Some(url)
            )
        }),
    };
    if attachment.is_none() && state.is_none() {
        let label = if alt.trim().is_empty() { url } else { alt }.to_string();
        if let Some(remote) = remote_image_source(url) {
            return ConversationMarkdownImage::Content {
                url: remote.to_string(),
                label,
                open_path: None,
            };
        }
        return match local {
            ResolvedLocalImage::Pending => ConversationMarkdownImage::Loading {
                label: fallback_label,
            },
            ResolvedLocalImage::Found { url, absolute_path } => {
                ConversationMarkdownImage::Content {
                    url,
                    label,
                    open_path: Some(absolute_path),
                }
            }
            ResolvedLocalImage::Missing => ConversationMarkdownImage::Missing {
                label: fallback_label,
            },
        };
    }
    match state {
        Some(ImageMetadataState::Loading) => ConversationMarkdownImage::Loading {
            label: fallback_label,
        },
        Some(ImageMetadataState::Ready(image))
            if image.exists
                && image
                    .proxy_url
                    .as_deref()
                    .is_some_and(|url| !url.is_empty()) =>
        {
            ConversationMarkdownImage::Ready {
                url: image.proxy_url.clone().unwrap_or_default(),
                label: shortened_label(
                    image
                        .file_name
                        .as_deref()
                        .filter(|value| !value.is_empty())
                        .unwrap_or(if alt.trim().is_empty() { url } else { alt }),
                ),
                format: image.format.clone(),
            }
        }
        Some(ImageMetadataState::Ready(_) | ImageMetadataState::Failed(_)) => {
            ConversationMarkdownImage::Missing {
                label: fallback_label,
            }
        }
        None => ConversationMarkdownImage::Loading {
            label: fallback_label,
        },
    }
}

pub(in crate::shell) fn conversation_find_matches(rows: &[String], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    rows.iter()
        .enumerate()
        .flat_map(|(row, text)| {
            let count = super::find::text_match_ranges(text, &query).len();
            std::iter::repeat_n(row, count)
        })
        .collect()
}

pub(in crate::shell) fn next_conversation_find_index(
    current: usize,
    count: usize,
    has_navigated: bool,
    delta: isize,
) -> usize {
    debug_assert!(count > 0);
    if !has_navigated {
        return if delta < 0 { count - 1 } else { 0 };
    }
    (current as isize + delta).rem_euclid(count as isize) as usize
}

pub(in crate::shell) trait PaneNodeRenderLookup {
    fn find_leaf_for_render(&self, id: PaneId) -> Option<&PaneLeaf>;
}

impl PaneNodeRenderLookup for PaneNode {
    fn find_leaf_for_render(&self, id: PaneId) -> Option<&PaneLeaf> {
        match self {
            PaneNode::Leaf(leaf) => (leaf.id == id).then_some(leaf),
            PaneNode::Split(split) => split.children[0]
                .find_leaf_for_render(id)
                .or_else(|| split.children[1].find_leaf_for_render(id)),
        }
    }
}

#[cfg(test)]
mod transcript_regressions {
    use super::*;

    fn visible(source: &str) -> String {
        conversation_inline_pieces(source)
            .into_iter()
            .filter_map(|piece| match piece {
                ConversationInlinePiece::Text(text) => Some(text.text),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("")
    }

    #[test]
    fn bare_files_keep_prose_ranges_and_probe_the_start_position() {
        let source = concat!(
            "資料：20261219_SMB向け提案資料_ワイヤー_v4.html（20261219_表紙_清書.html）",
            "：report.md、a.webp〜b.webp～「見本_01.webp」・src/main.rs:42:5。",
            "foo/bar.ts#L10C2 (notes.markdown), app.config! data.sqlite3 ",
            "README:12-15:4 test.rs#L4C2-L7C3 src/Makefile dir\\file a.code-workspace",
        );
        let found = bare_prose_links(source, 3)
            .into_iter()
            .map(|link| {
                let ConversationLinkAction::File(target) = link.action else {
                    panic!("expected a file")
                };
                let label = &source[link.hit_range.start - 3..link.hit_range.end - 3];
                (label, target)
            })
            .collect::<Vec<_>>();
        let expected = [
            "20261219_SMB向け提案資料_ワイヤー_v4.html",
            "20261219_表紙_清書.html",
            "report.md",
            "a.webp",
            "b.webp",
            "見本_01.webp",
            "src/main.rs:42:5",
            "foo/bar.ts#L10C2",
            "notes.markdown",
            "app.config",
            "data.sqlite3",
            "README:12-15:4",
            "test.rs#L4C2-L7C3",
            "src/Makefile",
            "dir\\file",
            "a.code-workspace",
        ];
        assert_eq!(found.len(), expected.len(), "{found:?}");
        for ((label, path), expected) in found.into_iter().zip(expected) {
            assert_eq!(label, expected);
            let target = match label {
                "foo/bar.ts#L10C2" => "foo/bar.ts:10:2",
                "README:12-15:4" => "README:12",
                "test.rs#L4C2-L7C3" => "test.rs:4:2",
                _ => label,
            };
            assert_eq!(path, target);
        }
    }

    #[test]
    fn bare_files_skip_addresses_and_non_paths() {
        let source = concat!(
            "v1.2 1.5 foo.1 foo.bar() foo.x(...) obj.getValue obj.aB foo.something ",
            "data:image/png;base64,... DATA:VIDEO/mp4 data:audio/wav TEL:123 ",
            "ftp://example.com/a.html 2026-12-20T00:24:50 2026-12-20T00:24:50+09:00 ",
            "https://example.com/a.html www.example.com user@example.com mailto:a@b.com",
        );
        let links = bare_prose_links(source, 0);
        assert_eq!(links.len(), 4, "{links:?}");
        assert!(links
            .iter()
            .all(|link| matches!(link.action, ConversationLinkAction::External(_))));
    }

    #[test]
    fn bare_files_share_prose_rules_with_vault_spans() {
        let source = "資料：report.md。\n\n```\nignore.html\n```";
        let document = parser::parse_vault_document(source);
        let links = conversation_links(&document, source);
        assert_eq!(links.len(), 1);
        assert_eq!(&source[links[0].hit_range.clone()], "report.md");
    }

    #[test]
    fn ses_24_nested_emphasis_keeps_inline_semantics() {
        assert_eq!(
            visible("**see `foo.rs` and [docs](https://example.com)**"),
            "see foo.rs and docs"
        );
        assert_eq!(visible("~removed~"), "removed");
    }

    #[test]
    fn ses_25_chat_preserves_vault_dialect_literals() {
        for source in [
            "%%comment%%",
            "{{ x }}",
            "$x$",
            "==x==",
            "text ^id",
            "%%\nhidden\n%%",
            "$$\nx\n$$",
        ] {
            assert_eq!(conversation_markdown_plain_text(source), source);
        }
    }

    #[test]
    fn ses_26_positions_survive_link_projection() {
        let source = "`src/main.rs:12:5`";
        let document = parser::parse_vault_document(source);
        assert_eq!(
            conversation_links(&document, source)[0].action,
            ConversationLinkAction::File("src/main.rs:12:5".into())
        );
    }

    #[test]
    fn local_images_stay_loading_until_the_probe_confirms_a_result() {
        let metadata = HashMap::new();
        assert_eq!(
            conversation_markdown_image_state(
                "out/shot.png",
                "shot",
                &metadata,
                ResolvedLocalImage::Pending
            ),
            ConversationMarkdownImage::Loading {
                label: "shot".into()
            },
        );
        assert_eq!(
            conversation_markdown_image_state(
                "out/shot.png",
                "shot",
                &metadata,
                ResolvedLocalImage::Missing
            ),
            ConversationMarkdownImage::Missing {
                label: "shot".into()
            },
        );
        assert!(matches!(
            conversation_markdown_image_state("out/shot.png", "shot", &metadata, ResolvedLocalImage::Found {
                url: "http://localhost/shot.png".into(),
                absolute_path: "/worktree/out/shot.png".into(),
            }),
            ConversationMarkdownImage::Content { open_path: Some(path), .. } if path == "/worktree/out/shot.png"
        ));
    }

    #[test]
    fn ses_28_paths_allow_three_spaces_but_no_control_whitespace() {
        assert!(looks_like_conversation_file_path(
            "~/Documents/My Notes/draft one.md"
        ));
        assert!(!looks_like_conversation_file_path(
            "one two three four five.md"
        ));
        assert!(!looks_like_conversation_file_path("a/\tb.md"));
    }

    #[test]
    fn ses_87_reference_links_and_entities_are_rendered() {
        assert_eq!(
            conversation_markdown_plain_text(
                "[docs][ref] &amp; &#x65E5;\n\n[ref]: https://example.com"
            ),
            "docs & 日"
        );
    }

    #[test]
    fn ses_88_tables_require_a_separator_and_allow_no_edge_pipe() {
        let blocks =
            |s: &str| conversation_markdown_blocks(s, &parser::parse_vault_document(s).lines);
        assert!(matches!(
            &blocks("| a | b |")[0],
            ConversationMarkdownBlock::Paragraph(_)
        ));
        assert!(matches!(
            &blocks("a | b\n-- | --\nc | d")[0],
            ConversationMarkdownBlock::Table(_)
        ));
    }
}
