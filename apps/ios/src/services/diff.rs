//! Diffs the phone computes from whole old and new contents (the server
//! sends contents, not patches), and the small lexer that colours code
//! (SwiftUI app: ChroDomain `LineDiff`, `DiffHunks`, `ChangeBase`,
//! `SyntaxTokens`, Diff/DiffBodies.swift `SplitRows`).
use super::checkout::FileChange;
use super::editor::extension;
use std::collections::HashSet;

/// One step of a line diff over the longest common subsequence; 1-based numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineOp {
    Context { old: usize, new: usize },
    Added { new: usize },
    Removed { old: usize },
}

/// The mock's `lineDiff`: additions before removals where both fit.
pub fn line_diff(old: &[&str], new: &[&str]) -> Vec<LineOp> {
    let (n, m) = (old.len(), new.len());
    // lengths[i][j]: LCS length of old[i..] and new[j..], one row per old line.
    let width = m + 1;
    let mut lengths = vec![0u32; (n + 1) * width];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lengths[i * width + j] = if old[i] == new[j] {
                lengths[(i + 1) * width + j + 1] + 1
            } else {
                lengths[(i + 1) * width + j].max(lengths[i * width + j + 1])
            };
        }
    }
    let mut ops = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && old[i] == new[j] {
            ops.push(LineOp::Context {
                old: i + 1,
                new: j + 1,
            });
            i += 1;
            j += 1;
        } else if j < m && (i >= n || lengths[i * width + j + 1] >= lengths[(i + 1) * width + j]) {
            ops.push(LineOp::Added { new: j + 1 });
            j += 1;
        } else {
            ops.push(LineOp::Removed { old: i + 1 });
            i += 1;
        }
    }
    ops
}

/// Lines as git counts them: a trailing newline ends the last line.
pub fn git_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') {
        lines.pop();
    }
    lines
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
pub enum LineKind {
    Context,
    Added,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old_number: Option<usize>,
    pub new_number: Option<usize>,
    pub text: String,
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

/// Every line of both sides in order, deletions kept where they were (the
/// document diff of prose files).
pub fn document(old: &str, new: &str) -> Vec<DiffLine> {
    let (old_lines, new_lines) = (git_lines(old), git_lines(new));
    line_diff(&old_lines, &new_lines)
        .into_iter()
        .map(|op| match op {
            LineOp::Context { old, new } => DiffLine {
                kind: LineKind::Context,
                old_number: Some(old),
                new_number: Some(new),
                text: new_lines[new - 1].to_owned(),
            },
            LineOp::Added { new } => DiffLine {
                kind: LineKind::Added,
                old_number: None,
                new_number: Some(new),
                text: new_lines[new - 1].to_owned(),
            },
            LineOp::Removed { old } => DiffLine {
                kind: LineKind::Removed,
                old_number: Some(old),
                new_number: None,
                text: old_lines[old - 1].to_owned(),
            },
        })
        .collect()
}

pub fn stats(old: &str, new: &str) -> Stats {
    line_diff(&git_lines(old), &git_lines(new))
        .into_iter()
        .fold(Stats::default(), |mut stats, op| {
            match op {
                LineOp::Added { .. } => stats.additions += 1,
                LineOp::Removed { .. } => stats.deletions += 1,
                LineOp::Context { .. } => {}
            }
            stats
        })
}

/// A unified diff's hunks with three lines of context.
pub fn hunks(old: &str, new: &str) -> Vec<Hunk> {
    let all = document(old, new);
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (index, line) in all.iter().enumerate() {
        if line.kind == LineKind::Context {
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
    ranges
        .into_iter()
        .map(|(low, high)| {
            let lines = all[low..=high].to_vec();
            let old_count = lines.iter().filter(|l| l.kind != LineKind::Added).count();
            let new_count = lines.iter().filter(|l| l.kind != LineKind::Removed).count();
            // git writes an empty side's start as the line before it (0 at the top).
            let previous = |side: fn(&DiffLine) -> Option<usize>| {
                all[..low].iter().rev().find_map(side).unwrap_or(0)
            };
            let old_start = if old_count == 0 {
                previous(|l| l.old_number)
            } else {
                lines.iter().find_map(|l| l.old_number).unwrap_or(0)
            };
            let new_start = if new_count == 0 {
                previous(|l| l.new_number)
            } else {
                lines.iter().find_map(|l| l.new_number).unwrap_or(0)
            };
            Hunk {
                header: format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@"),
                lines,
            }
        })
        .collect()
}

/// A row of the split view: removals beside the additions that replaced them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SplitPair {
    pub old: Option<DiffLine>,
    pub new: Option<DiffLine>,
}

pub fn split_pairs(lines: &[DiffLine]) -> Vec<SplitPair> {
    let mut pairs = Vec::new();
    let (mut removed, mut added): (Vec<DiffLine>, Vec<DiffLine>) = (Vec::new(), Vec::new());
    fn flush(pairs: &mut Vec<SplitPair>, removed: &mut Vec<DiffLine>, added: &mut Vec<DiffLine>) {
        let count = removed.len().max(added.len());
        let mut r = removed.drain(..);
        let mut a = added.drain(..);
        for _ in 0..count {
            pairs.push(SplitPair {
                old: r.next(),
                new: a.next(),
            });
        }
    }
    for line in lines {
        match line.kind {
            LineKind::Removed => removed.push(line.clone()),
            LineKind::Added => added.push(line.clone()),
            LineKind::Context => {
                flush(&mut pairs, &mut removed, &mut added);
                pairs.push(SplitPair {
                    old: Some(line.clone()),
                    new: Some(line.clone()),
                });
            }
        }
    }
    flush(&mut pairs, &mut removed, &mut added);
    pairs
}

/// What an open file's change markers compare against (use-change-base.ts).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeBase {
    /// The diff has not loaded yet: no markers rather than wrong ones.
    Unknown,
    /// Not in the diff: the file on disk is its own base.
    Unchanged,
    Changed(String),
    /// In the diff without comparable text (binary, omitted).
    Unavailable,
}

impl ChangeBase {
    /// `changes` is `None` while the diff is still loading.
    pub fn resolve(path: &str, changes: Option<&[FileChange]>) -> Self {
        let target = path.trim_start_matches('/');
        let Some(changes) = changes else {
            return Self::Unknown;
        };
        match changes
            .iter()
            .find(|c| c.path().trim_start_matches('/') == target)
        {
            None => Self::Unchanged,
            Some(change) if change.diff.is_binary || change.diff.content_omitted => {
                Self::Unavailable
            }
            Some(change) => Self::Changed(change.old_content().to_owned()),
        }
    }

    /// The text to mark changes against, given the file as last read from disk.
    pub fn text<'a>(&'a self, disk: Option<&'a str>) -> Option<&'a str> {
        match self {
            Self::Changed(base) => Some(base),
            Self::Unchanged => disk,
            Self::Unknown | Self::Unavailable => None,
        }
    }
}

/// 1-based lines of `text` added or edited against `base` (the gutter's green bar).
pub fn changed_lines(base: Option<&str>, text: &str) -> HashSet<usize> {
    let Some(base) = base else {
        return HashSet::new();
    };
    line_diff(&git_lines(base), &git_lines(text))
        .into_iter()
        .filter_map(|op| match op {
            LineOp::Added { new } => Some(new),
            _ => None,
        })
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
        let found = hunks(&old, &new);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].header, "@@ -1,5 +1,5 @@");
        assert_eq!(found[1].header, "@@ -8,5 +8,4 @@");
        let kinds: Vec<LineKind> = found[0].lines.iter().map(|l| l.kind).collect();
        use LineKind::{Added, Context, Removed};
        assert_eq!(kinds, [Context, Added, Removed, Context, Context, Context]);
        assert_eq!(
            stats(&old, &new),
            Stats {
                additions: 1,
                deletions: 2
            }
        );
        assert_eq!(hunks("", "a\n")[0].header, "@@ -0,0 +1,1 @@");
        assert!(hunks("same\n", "same\n").is_empty());
    }

    #[test]
    fn split_pairs_put_removals_beside_their_replacements() {
        let lines = document("a\nb\nc\n", "a\nB\nB2\nc\n");
        let pairs = split_pairs(&lines);
        let shape: Vec<(Option<&str>, Option<&str>)> = pairs
            .iter()
            .map(|p| {
                (
                    p.old.as_ref().map(|l| l.text.as_str()),
                    p.new.as_ref().map(|l| l.text.as_str()),
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                (Some("a"), Some("a")),
                (Some("b"), Some("B")),
                (None, Some("B2")),
                (Some("c"), Some("c"))
            ]
        );
    }

    #[test]
    fn the_change_base_follows_the_scopes_diff() {
        let change = FileChange {
            diff: decode_diff(json!({"change": "modified", "old_path": "/a.md", "new_path": "/a.md", "old_content": "x\n", "new_content": "y\n"})).unwrap(),
        };
        let changes = [change];
        assert_eq!(ChangeBase::resolve("a.md", None), ChangeBase::Unknown);
        assert_eq!(
            ChangeBase::resolve("a.md", Some(&changes)),
            ChangeBase::Changed("x\n".into())
        );
        assert_eq!(
            ChangeBase::resolve("b.md", Some(&changes)),
            ChangeBase::Unchanged
        );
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
