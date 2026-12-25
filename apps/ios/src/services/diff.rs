//! Diffs the phone shows from whole old and new contents (the server sends
//! contents, not patches), and the small lexer that colours code. The line diff
//! and the change base are the shared `domain_rules::line_diff`.
use super::checkout::{FileChange, PanelCalls};
use super::editor::extension;
use domain_rules::line_diff::{
    diff_lines, pair_diff_rows, ChangeBase, ChangedFile, DiffLine, DiffLineKind, MAX_DIFF_BYTES,
};
use mobile_link::{client::RawRequest, routes::BINARY_FILE, wire::MAX_BINARY_REPLY_BYTES};
use server_contract::DiffChangeKind;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// Whether `old` and `new` are small enough to diff line by line.
pub fn is_inline(old: &str, new: &str) -> bool {
    old.len().saturating_add(new.len()) <= MAX_DIFF_BYTES
}

const PROSE_EXTENSIONS: [&str; 4] = ["md", "mdx", "markdown", "txt"];
const IMAGE_EXTENSIONS: [&str; 11] = [
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "avif", "ico", "tiff", "tif",
];

/// Documents (markdown, text) render as a whole document, not a patch.
pub fn is_prose(path: &str) -> bool {
    PROSE_EXTENSIONS.contains(&extension(path).as_str())
}

pub fn is_image(path: &str) -> bool {
    IMAGE_EXTENSIONS.contains(&extension(path).as_str())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Before,
    After,
}

impl Side {
    fn request(self, run: &str, path: &str) -> RawRequest {
        // Older hosts require relative_path. Never send it for the base:
        // ignoring a new "side" parameter would silently show two After images.
        let key = match self {
            Self::Before => "diff_base_path",
            Self::After => "relative_path",
        };
        RawRequest::route(&BINARY_FILE.run, &[run]).query(key, path)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum ImageSource<'a> {
    Absent,
    Inline(&'a str, &'a str),
    Fetch(Side, &'a str),
}

pub fn image_source(change: &FileChange, side: Side) -> ImageSource<'_> {
    let diff = &change.diff;
    let (path, content) = match side {
        Side::Before if diff.change == DiffChangeKind::Added => return ImageSource::Absent,
        Side::After if diff.change == DiffChangeKind::Deleted => return ImageSource::Absent,
        Side::Before => (diff.old_path.as_deref(), change.old_content()),
        Side::After => (diff.new_path.as_deref(), change.new_content()),
    };
    let path = path.unwrap_or(change.path());
    if extension(path) == "svg" && !diff.content_omitted && !content.is_empty() {
        ImageSource::Inline(path, content)
    } else {
        ImageSource::Fetch(side, path)
    }
}

pub fn check_image_size(size: usize) -> Result<(), &'static str> {
    match size {
        0 => Err("Empty image"),
        1..=MAX_BINARY_REPLY_BYTES => Ok(()),
        _ => Err("Exceeds the 8 MiB preview limit"),
    }
}

pub async fn image_bytes(
    calls: &PanelCalls,
    run: &str,
    side: Side,
    path: &str,
) -> Result<Vec<u8>, &'static str> {
    let (bytes, _) = calls
        .bytes(side.request(run, path))
        .await
        .map_err(|error| {
            if error.code.as_str() == "reply_too_large" {
                "Exceeds the 8 MiB preview limit"
            } else {
                "Image unavailable"
            }
        })?;
    check_image_size(bytes.len())?;
    Ok(bytes)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub header: String,
    pub lines: Vec<DiffLine>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub additions: usize,
    pub deletions: usize,
}

/// Lines of context around each change.
pub const CONTEXT: usize = 3;

pub fn stats(old: &str, new: &str) -> Option<Stats> {
    Some(
        diff_lines(old, new)?
            .iter()
            .fold(Stats::default(), |mut stats, line| {
                match line.kind {
                    DiffLineKind::Addition => stats.additions += 1,
                    DiffLineKind::Deletion => stats.deletions += 1,
                    DiffLineKind::Context => {}
                }
                stats
            }),
    )
}

/// The words that changed between a deleted line and the added line that
/// replaced it, by each line's number on its own side.
#[derive(Debug, Default)]
pub struct WordChanges {
    old: HashMap<usize, Range<usize>>,
    new: HashMap<usize, Range<usize>>,
}

impl WordChanges {
    /// Pairs a hunk's deletions with its additions row by row, as Split shows them.
    pub fn of(lines: &[DiffLine]) -> Self {
        let mut changes = Self::default();
        for pair in pair_diff_rows(lines) {
            let (Some(old), Some(new)) = pair else {
                continue;
            };
            if old.kind != DiffLineKind::Deletion || new.kind != DiffLineKind::Addition {
                continue;
            }
            let (Some(old_line), Some(new_line), Some((before, after))) = (
                old.old_line,
                new.new_line,
                changed_spans(&old.text, &new.text),
            ) else {
                continue;
            };
            changes.old.insert(old_line, before);
            changes.new.insert(new_line, after);
        }
        changes
    }

    /// The bytes of `line`'s text to mark, if any.
    pub fn span(&self, line: &DiffLine) -> Option<Range<usize>> {
        let span = match line.kind {
            DiffLineKind::Deletion => self.old.get(&line.old_line?),
            DiffLineKind::Addition => self.new.get(&line.new_line?),
            DiffLineKind::Context => None,
        }?;
        (!span.is_empty()).then(|| span.clone())
    }
}

/// The byte ranges of `old` and `new` between their common start and common
/// end, widened to whole words. None when the lines share neither, since the
/// whole line is then the change, or when they are equal.
pub fn changed_spans(old: &str, new: &str) -> Option<(Range<usize>, Range<usize>)> {
    if old == new {
        return None;
    }
    // Code's words; other scripts are compared character by character.
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut prefix = old
        .char_indices()
        .zip(new.chars())
        .find(|((_, a), b)| a != b)
        .map_or(old.len().min(new.len()), |((i, _), _)| i);
    // A word cut in two counts as changed from its start.
    let cut = |text: &str, at: usize| {
        let before = text[..at].chars().next_back().is_some_and(is_word);
        let after = text[at..].chars().next().is_some_and(is_word);
        before && after
    };
    while prefix > 0 && (cut(old, prefix) || cut(new, prefix)) {
        prefix -= old[..prefix].chars().next_back().map_or(1, char::len_utf8);
    }
    let (old_rest, new_rest) = (&old[prefix..], &new[prefix..]);
    let mut suffix = old_rest
        .chars()
        .rev()
        .zip(new_rest.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    while suffix > 0 && (cut(old, old.len() - suffix) || cut(new, new.len() - suffix)) {
        suffix -= old[old.len() - suffix..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
    }
    if prefix == 0 && suffix == 0 {
        return None;
    }
    Some((prefix..old.len() - suffix, prefix..new.len() - suffix))
}

/// What git writes after a hunk's range: the last line above the hunk that
/// starts with a letter, `_` or `$` (its default function header), at most
/// 80 bytes.
fn enclosing<'a>(old_lines: &[&'a str], first: usize) -> Option<&'a str> {
    let above = old_lines.get(..first.saturating_sub(1))?;
    let line = above
        .iter()
        .rev()
        .find(|line| line.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$'))?
        .trim_end();
    let mut end = line.len().min(80);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    Some(&line[..end])
}

/// A unified diff's hunks with three lines of context; None past the size cap.
pub fn hunks(old: &str, new: &str) -> Option<Vec<Hunk>> {
    let all = diff_lines(old, new)?;
    let old_lines: Vec<&str> = old.lines().collect();
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (index, line) in all.iter().enumerate() {
        if line.kind == DiffLineKind::Context {
            continue;
        }
        let low = index.saturating_sub(CONTEXT);
        let high = (index + CONTEXT).min(all.len() - 1);
        match ranges.last_mut() {
            // Changes whose context windows touch or overlap share a hunk.
            Some(last) if low <= last.1 + 1 => last.1 = last.1.max(high),
            _ => ranges.push((low, high)),
        }
    }
    Some(
        ranges
            .into_iter()
            .map(|(low, high)| {
                let lines = all[low..=high].to_vec();
                let old_count = lines
                    .iter()
                    .filter(|l| l.kind != DiffLineKind::Addition)
                    .count();
                let new_count = lines
                    .iter()
                    .filter(|l| l.kind != DiffLineKind::Deletion)
                    .count();
                // git writes an empty side's start as the line before it (0 at the top).
                let previous = |side: fn(&DiffLine) -> Option<usize>| {
                    all[..low].iter().rev().find_map(side).unwrap_or(0)
                };
                let old_start = if old_count == 0 {
                    previous(|l| l.old_line)
                } else {
                    lines.iter().find_map(|l| l.old_line).unwrap_or(0)
                };
                let new_start = if new_count == 0 {
                    previous(|l| l.new_line)
                } else {
                    lines.iter().find_map(|l| l.new_line).unwrap_or(0)
                };
                let range = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@");
                // An empty side's start is the line before the hunk.
                let first = if old_count == 0 {
                    old_start + 1
                } else {
                    old_start
                };
                let header = match enclosing(&old_lines, first) {
                    Some(context) => format!("{range} {context}"),
                    None => range,
                };
                Hunk { header, lines }
            })
            .collect(),
    )
}

/// What an open file's change markers compare against (use-change-base.ts);
/// `changes` is `None` while the diff is still loading.
pub fn change_base(path: &str, changes: Option<&[FileChange]>) -> ChangeBase {
    let files = changes
        .unwrap_or_default()
        .iter()
        .map(|change| ChangedFile {
            path: change.path(),
            old_text: (!change.diff.is_binary && !change.diff.content_omitted)
                .then(|| change.old_content()),
        });
    ChangeBase::resolve(path, files, changes.is_none())
}

/// 1-based lines of `text` added or edited against `base` (the gutter's green bar).
pub fn changed_lines(base: Option<&str>, text: &str) -> HashSet<usize> {
    let Some(lines) = base.and_then(|base| diff_lines(base, text)) else {
        return HashSet::new();
    };
    lines
        .into_iter()
        .filter(|line| line.kind == DiffLineKind::Addition)
        .filter_map(|line| line.new_line)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenKind {
    Plain,
    Keyword,
    Function,
    Type,
    String,
    Comment,
}

/// A coloured run of a line; `range` is in bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: TokenKind,
    pub range: std::ops::Range<usize>,
}

const CODE_EXTENSIONS: [&str; 22] = [
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "swift", "rs", "go", "java", "kt", "c", "h", "cc",
    "cpp", "hpp", "cs", "py", "rb", "php", "scala", "dart",
];

const KEYWORDS: &[&str] = &[
    "export",
    "import",
    "from",
    "as",
    "default",
    "function",
    "return",
    "if",
    "else",
    "for",
    "while",
    "do",
    "switch",
    "case",
    "break",
    "continue",
    "throw",
    "try",
    "catch",
    "finally",
    "new",
    "const",
    "let",
    "var",
    "class",
    "interface",
    "type",
    "enum",
    "extends",
    "implements",
    "public",
    "private",
    "protected",
    "static",
    "async",
    "await",
    "yield",
    "in",
    "of",
    "typeof",
    "instanceof",
    "void",
    "delete",
    "this",
    "super",
    "true",
    "false",
    "null",
    "undefined",
    "fn",
    "pub",
    "use",
    "mod",
    "impl",
    "struct",
    "trait",
    "match",
    "mut",
    "self",
    "Self",
    "func",
    "guard",
    "def",
    "elif",
    "lambda",
    "pass",
    "None",
    "True",
    "False",
    "package",
    "go",
    "defer",
    "where",
    "protocol",
    "extension",
];

const PRIMITIVE_TYPES: [&str; 9] = [
    "string", "number", "boolean", "bigint", "symbol", "any", "unknown", "never", "object",
];

/// Whether a path gets highlighted at all (the C-like family).
pub fn is_code(path: &str) -> bool {
    CODE_EXTENSIONS.contains(&extension(path).as_str())
}

fn is_word_start(c: char) -> bool {
    c.is_alphabetic() || c == '_' || c == '$'
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// Strings, comments, keywords, called functions and type names; other
/// languages are one plain run.
pub fn tokenize(line: &str, path: &str) -> Vec<Token> {
    if !is_code(path) {
        return vec![Token {
            kind: TokenKind::Plain,
            range: 0..line.len(),
        }];
    }
    let python = extension(path) == "py";
    let chars: Vec<(usize, char)> = line.char_indices().collect();
    let byte = |index: usize| chars.get(index).map_or(line.len(), |(b, _)| *b);
    let mut tokens: Vec<Token> = Vec::new();
    let mut push = |kind: TokenKind, range: std::ops::Range<usize>| {
        if range.is_empty() {
            return;
        }
        match tokens.last_mut() {
            Some(last) if last.kind == kind && last.range.end == range.start => {
                last.range.end = range.end
            }
            _ => tokens.push(Token { kind, range }),
        }
    };
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index].1;
        let next = chars.get(index + 1).map(|(_, c)| *c);
        if (c == '/' && next == Some('/')) || (c == '#' && python) {
            push(TokenKind::Comment, byte(index)..line.len());
            break;
        }
        if c == '"' || c == '\'' || c == '`' {
            let mut end = index + 1;
            while end < chars.len() && chars[end].1 != c {
                end += if chars[end].1 == '\\' { 2 } else { 1 };
            }
            let end = end.min(chars.len() - 1);
            push(TokenKind::String, byte(index)..byte(end + 1));
            index = end + 1;
            continue;
        }
        if is_word_start(c) {
            let mut end = index;
            while end < chars.len() && is_word(chars[end].1) {
                end += 1;
            }
            let word = &line[byte(index)..byte(end)];
            let first_upper = word.chars().next().is_some_and(char::is_uppercase);
            let kind = if KEYWORDS.contains(&word) {
                TokenKind::Keyword
            } else if chars.get(end).is_some_and(|(_, c)| *c == '(') {
                if first_upper {
                    TokenKind::Type
                } else {
                    TokenKind::Function
                }
            } else if first_upper || PRIMITIVE_TYPES.contains(&word) {
                TokenKind::Type
            } else {
                TokenKind::Plain
            };
            push(kind, byte(index)..byte(end));
            index = end;
            continue;
        }
        push(TokenKind::Plain, byte(index)..byte(index + 1));
        index += 1;
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::checkout::decode_diff;
    use serde_json::json;

    #[test]
    fn an_inserted_argument_is_the_only_change_marked() {
        let old = "    fn visible(&self, cx: &App) -> bool {";
        let new = "    fn visible(&self, id: gpui::EntityId, cx: &App) -> bool {";
        let (before, after) = changed_spans(old, new).unwrap();
        assert!(before.is_empty());
        assert_eq!(&new[after], "id: gpui::EntityId, ");
    }

    #[test]
    fn a_narrowed_import_marks_what_each_side_lost_and_kept() {
        let old = "use crate::shell::{PanelRoute, Route};";
        let new = "use crate::shell::PanelRoute;";
        let (before, after) = changed_spans(old, new).unwrap();
        assert_eq!(&old[before], "{PanelRoute, Route}");
        assert_eq!(&new[after], "PanelRoute");
    }

    #[test]
    fn a_renamed_word_is_marked_whole() {
        let (before, after) = changed_spans("let count = 1;", "let counter = 1;").unwrap();
        assert_eq!(&"let count = 1;"[before], "count");
        assert_eq!(&"let counter = 1;"[after], "counter");
    }

    #[test]
    fn lines_with_nothing_in_common_are_not_marked_within() {
        assert_eq!(changed_spans("alpha", "omega"), None);
        assert_eq!(changed_spans("same", "same"), None);
        let (before, after) = changed_spans("名前を変える", "名前を直す").unwrap();
        assert_eq!(&"名前を変える"[before], "変える");
        assert_eq!(&"名前を直す"[after], "直す");
    }

    #[test]
    fn only_a_deletion_replaced_by_an_addition_gets_word_marks() {
        let hunk = hunks("a\nuse x::{A, B};\nc\n", "a\nuse x::A;\nc\nd\n").unwrap();
        let changes = WordChanges::of(&hunk[0].lines);
        let marked: Vec<_> = hunk[0]
            .lines
            .iter()
            .map(|line| changes.span(line).map(|span| line.text[span].to_owned()))
            .collect();
        assert_eq!(
            marked,
            [None, Some("{A, B}".into()), Some("A".into()), None, None]
        );
    }

    #[test]
    fn image_revisions_follow_change_kind_and_original_paths() {
        use ImageSource::*;
        use Side::*;
        let mut change = FileChange {
            diff: decode_diff(json!({"change":"renamed","old_path":"old.png","new_path":"new.svg","is_binary": true})).unwrap(),
        };
        assert_eq!(image_source(&change, Before), Fetch(Before, "old.png"));
        assert_eq!(image_source(&change, After), Fetch(After, "new.svg"));
        change.diff.change = DiffChangeKind::Deleted;
        assert_eq!(image_source(&change, After), Absent);
        assert_eq!(image_source(&change, Before), Fetch(Before, "old.png"));
        change.diff.change = DiffChangeKind::Added;
        assert_eq!(image_source(&change, Before), Absent);
        assert_eq!(image_source(&change, After), Fetch(After, "new.svg"));
    }

    #[test]
    fn inline_svg_uses_each_snapshot_and_fetches_omitted_bytes() {
        use crate::services::checkout::testing::diff_json;
        let mut change = FileChange {
            diff: decode_diff(diff_json(
                "modified",
                "icon.SVG",
                Some("<svg/>"),
                Some("<svg></svg>"),
            ))
            .unwrap(),
        };
        assert_eq!(
            image_source(&change, Side::Before),
            ImageSource::Inline("icon.SVG", "<svg/>")
        );
        assert_eq!(
            image_source(&change, Side::After),
            ImageSource::Inline("icon.SVG", "<svg></svg>")
        );
        change.diff.content_omitted = true;
        assert_eq!(
            image_source(&change, Side::Before),
            ImageSource::Fetch(Side::Before, "icon.SVG")
        );
    }

    #[test]
    fn image_bytes_must_fit_a_mobile_binary_reply() {
        assert!(check_image_size(0).is_err());
        assert!(check_image_size(MAX_BINARY_REPLY_BYTES).is_ok());
        assert!(check_image_size(MAX_BINARY_REPLY_BYTES + 1).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn binary_replies_are_distinct_and_never_fall_back_to_the_worktree() {
        use crate::services::checkout::testing::client;
        use mobile_link::client::testing::{binary_reply, default_answer, err, ok, FakeDesk};
        let desk = FakeDesk::new();
        desk.answer(|request| {
            if request.method != "request" {
                return default_answer(request);
            }
            assert_eq!(request.params["path"], "/rpc/task-runs/run/binary-file");
            let query = &request.params["query"];
            let id = &request.id;
            let answer = if query["relative_path"] == "a.png" {
                binary_reply(id, 200, "image/png", b"current")
            } else if query["diff_base_path"] == "a.png" {
                binary_reply(id, 200, "image/png", b"original")
            } else if query["diff_base_path"] == "huge.png" {
                err(id, "reply_too_large", "too large")
            } else if query["diff_base_path"] == "large-blob.png" {
                binary_reply(id, 413, "application/octet-stream", b"")
            } else {
                assert_eq!(query, &json!({"diff_base_path":"legacy.png"}));
                ok(
                    id,
                    json!({"status":400,"body":{"message":"relative_path required"}}),
                )
            };
            vec![answer]
        });
        let calls = PanelCalls::new(client(&desk));
        assert_eq!(
            image_bytes(&calls, "run", Side::Before, "a.png")
                .await
                .unwrap(),
            b"original"
        );
        assert_eq!(
            image_bytes(&calls, "run", Side::After, "a.png")
                .await
                .unwrap(),
            b"current"
        );
        assert_eq!(
            image_bytes(&calls, "run", Side::Before, "huge.png").await,
            Err("Exceeds the 8 MiB preview limit")
        );
        assert_eq!(
            image_bytes(&calls, "run", Side::Before, "large-blob.png").await,
            Err("Exceeds the 8 MiB preview limit")
        );
        assert!(image_bytes(&calls, "run", Side::Before, "legacy.png")
            .await
            .is_err());
    }

    #[test]
    fn hunks_keep_three_lines_of_context_and_git_headers() {
        let old = (1..=12).map(|n| format!("l{n}\n")).collect::<String>();
        let new = old.replace("l2\n", "two\n").replace("l11\n", "");
        let found = hunks(&old, &new).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].header, "@@ -1,5 +1,5 @@");
        assert_eq!(found[1].header, "@@ -8,5 +8,4 @@ l7");
        let kinds: Vec<DiffLineKind> = found[0].lines.iter().map(|l| l.kind).collect();
        use DiffLineKind::{Addition, Context, Deletion};
        assert_eq!(
            kinds,
            [Context, Deletion, Addition, Context, Context, Context]
        );
        assert_eq!(
            stats(&old, &new),
            Some(Stats {
                additions: 1,
                deletions: 2
            })
        );
        assert_eq!(hunks("", "a\n").unwrap()[0].header, "@@ -0,0 +1,1 @@");
        assert!(hunks("same\n", "same\n").unwrap().is_empty());
    }

    #[test]
    fn a_hunk_names_the_declaration_it_is_in_as_git_does() {
        let old = "use a;\n\nenum Source {\n    One,\n}\n\nimpl Source {\n    fn one() {\n        call();\n        more();\n        last();\n    }\n}\n";
        let new = old.replace("        last();", "        changed();");
        let found = hunks(old, &new).unwrap();
        assert_eq!(found[0].header, "@@ -8,6 +8,6 @@ impl Source {");
        let top = hunks("fn a() {}\n", "fn b() {}\n").unwrap();
        assert_eq!(
            top[0].header, "@@ -1,1 +1,1 @@",
            "nothing above the first line"
        );
    }

    #[test]
    fn nothing_is_computed_past_the_size_cap() {
        let huge = "x\n".repeat(MAX_DIFF_BYTES / 2 + 1);
        assert!(!is_inline(&huge, "changed\n"));
        assert_eq!(hunks(&huge, "changed\n"), None);
        assert_eq!(stats(&huge, "changed\n"), None);
        assert!(changed_lines(Some(&huge), "changed\n").is_empty());
    }

    #[test]
    fn the_change_base_follows_the_scopes_diff() {
        let change = FileChange {
            diff: decode_diff(json!({"change": "modified", "old_path": "/a.md", "new_path": "/a.md", "old_content": "x\n", "new_content": "y\n"})).unwrap(),
        };
        let changes = [change];
        assert_eq!(change_base("a.md", None), ChangeBase::Unknown);
        assert_eq!(
            change_base("a.md", Some(&changes)),
            ChangeBase::Changed("x\n".into())
        );
        assert_eq!(change_base("b.md", Some(&changes)), ChangeBase::Unchanged);
        assert_eq!(ChangeBase::Unchanged.text(Some("disk")), Some("disk"));
        assert_eq!(changed_lines(Some("a\nb\n"), "a\nB\nc\n"), [2, 3].into());
        assert!(changed_lines(None, "a").is_empty());
    }

    #[test]
    fn code_lines_are_coloured_by_kind() {
        let line = "export function f(a: string) { return Foo(\"x\") } // done";
        let runs: Vec<(TokenKind, &str)> = tokenize(line, "a.ts")
            .into_iter()
            .map(|t| (t.kind, &line[t.range]))
            .filter(|(k, _)| *k != TokenKind::Plain)
            .collect();
        assert_eq!(
            runs,
            [
                (TokenKind::Keyword, "export"),
                (TokenKind::Keyword, "function"),
                (TokenKind::Function, "f"),
                (TokenKind::Type, "string"),
                (TokenKind::Keyword, "return"),
                (TokenKind::Type, "Foo"),
                (TokenKind::String, "\"x\""),
                (TokenKind::Comment, "// done"),
            ]
        );
        assert_eq!(tokenize("# heading é", "a.md").len(), 1);
        assert_eq!(
            tokenize("x = 1 # note", "a.py").last().unwrap().kind,
            TokenKind::Comment
        );
        let open = "s = \"unterminated";
        assert_eq!(
            &open[tokenize(open, "a.rs").last().unwrap().range.clone()],
            "\"unterminated"
        );
    }
}
