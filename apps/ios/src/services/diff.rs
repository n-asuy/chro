//! Diffs the phone shows from whole old and new contents (the server sends
//! contents, not patches), and the small lexer that colours code. The line diff
//! and the change base are the shared `domain_rules::line_diff`.
use super::checkout::FileChange;
use super::editor::extension;
use domain_rules::line_diff::{
    diff_lines, ChangeBase, ChangedFile, DiffLine, DiffLineKind, MAX_DIFF_BYTES,
};
use std::collections::HashSet;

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

/// A unified diff's hunks with three lines of context; None past the size cap.
pub fn hunks(old: &str, new: &str) -> Option<Vec<Hunk>> {
    let all = diff_lines(old, new)?;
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
                Hunk {
                    header: format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@"),
                    lines,
                }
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
    fn hunks_keep_three_lines_of_context_and_git_headers() {
        let old = (1..=12).map(|n| format!("l{n}\n")).collect::<String>();
        let new = old.replace("l2\n", "two\n").replace("l11\n", "");
        let found = hunks(&old, &new).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].header, "@@ -1,5 +1,5 @@");
        assert_eq!(found[1].header, "@@ -8,5 +8,4 @@");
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
