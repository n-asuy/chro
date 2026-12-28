//! The desktop's diff view model: how a changed file renders, the rows a
//! hunk view shows, syntax colours, and a small cache of rendered diffs. The
//! line diff itself and the change-marker base are the shared rules in
//! `domain_rules::line_diff`.

use domain_rules::line_diff::{diff_lines, ChangeBase, ChangedFile};
pub use domain_rules::line_diff::{pair_diff_rows, DiffLine, DiffLineKind};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffRenderPolicy {
    Inline(Vec<DiffLine>),
    Equal,
    Binary,
    Omitted,
    TooLarge,
}

/// The change-marker base of `path` in the scope's diff.
pub fn resolve_change_base(
    path: &str,
    diffs: &[backend_protocol::WorkingDiffEntry],
    is_loading: bool,
) -> ChangeBase {
    let changes = diffs.iter().map(|entry| ChangedFile {
        path: &entry.path,
        old_text: (!entry.diff.is_binary && !entry.diff.content_omitted)
            .then(|| entry.diff.old_content.as_deref().unwrap_or_default()),
    });
    ChangeBase::resolve(path, changes, is_loading)
}

/// The text to mark changes against, given the file as last read from disk.
pub fn change_base_text(base: ChangeBase, disk_text: Option<&str>) -> Option<String> {
    base.text(disk_text).map(str::to_owned)
}

pub fn render_policy(
    old_content: Option<&str>,
    new_content: Option<&str>,
    is_binary: bool,
    content_omitted: bool,
) -> DiffRenderPolicy {
    if is_binary {
        return DiffRenderPolicy::Binary;
    }
    if content_omitted {
        return DiffRenderPolicy::Omitted;
    }
    let old = old_content.unwrap_or_default();
    let new = new_content.unwrap_or_default();
    if old == new {
        return DiffRenderPolicy::Equal;
    }
    diff_lines(old, new).map_or(DiffRenderPolicy::TooLarge, DiffRenderPolicy::Inline)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ending_changes_are_changes_as_git_and_the_phone_count_them() {
        let DiffRenderPolicy::Inline(rows) =
            render_policy(Some("a\r\nb\r\n"), Some("a\nb\n"), false, false)
        else {
            panic!("expected inline diff");
        };
        assert!(
            rows.iter().any(|row| row.kind != DiffLineKind::Context),
            "a CRLF to LF conversion must not read as unchanged: {rows:?}"
        );
    }

    #[test]
    fn binary_omitted_equal_and_large_policies_are_explicit() {
        assert_eq!(
            render_policy(None, None, true, false),
            DiffRenderPolicy::Binary
        );
        assert_eq!(
            render_policy(None, None, false, true),
            DiffRenderPolicy::Omitted
        );
        assert_eq!(
            render_policy(Some("x"), Some("x"), false, false),
            DiffRenderPolicy::Equal
        );
        // The client stops diffing where the server stops sending contents.
        assert_eq!(
            domain_rules::line_diff::MAX_DIFF_BYTES,
            backend_protocol::MAX_INLINE_DIFF_BYTES
        );
        let huge = "x".repeat(backend_protocol::MAX_INLINE_DIFF_BYTES);
        assert_eq!(
            render_policy(Some(&huge), Some("changed"), false, false),
            DiffRenderPolicy::TooLarge
        );
    }

    fn diff_entry(
        path: &str,
        old: Option<&str>,
        binary: bool,
    ) -> backend_protocol::WorkingDiffEntry {
        serde_json::from_value(serde_json::json!({
            "path": path,
            "diff": {
                "change": "modified",
                "old_path": path,
                "new_path": path,
                "old_content": old,
                "new_content": "new",
                "is_binary": binary,
                "content_omitted": false,
            },
        }))
        .unwrap()
    }

    #[test]
    fn a_file_in_the_diff_compares_against_its_old_content() {
        let diffs = [diff_entry("/docs/a.md", Some("old"), false)];
        assert_eq!(
            resolve_change_base("docs/a.md", &diffs, false),
            ChangeBase::Changed("old".into())
        );
        assert_eq!(
            resolve_change_base("/docs/a.md", &diffs, false),
            ChangeBase::Changed("old".into())
        );
    }

    #[test]
    fn a_new_file_compares_against_nothing() {
        let diffs = [diff_entry("a.md", None, false)];
        assert_eq!(
            resolve_change_base("a.md", &diffs, false),
            ChangeBase::Changed(String::new())
        );
    }

    #[test]
    fn a_file_outside_the_diff_waits_for_the_diff_to_load() {
        assert_eq!(resolve_change_base("a.md", &[], true), ChangeBase::Unknown);
        assert_eq!(
            resolve_change_base("a.md", &[], false),
            ChangeBase::Unchanged
        );
    }

    #[test]
    fn binary_files_have_no_comparable_text() {
        let diffs = [diff_entry("a.md", Some("old"), true)];
        assert_eq!(
            resolve_change_base("a.md", &diffs, false),
            ChangeBase::Unavailable
        );
    }

    #[test]
    fn the_base_text_falls_back_to_the_disk_for_unchanged_files() {
        assert_eq!(
            change_base_text(ChangeBase::Changed("old".into()), Some("disk")),
            Some("old".into())
        );
        assert_eq!(
            change_base_text(ChangeBase::Unchanged, Some("disk")),
            Some("disk".into())
        );
        assert_eq!(change_base_text(ChangeBase::Unknown, Some("disk")), None);
        assert_eq!(
            change_base_text(ChangeBase::Unavailable, Some("disk")),
            None
        );
    }
}

#[cfg(test)]
mod transcript_diff_regressions {
    use super::*;
    #[test]
    fn ses_8_diff_hunks_hide_distant_context_and_expand_without_losing_rows() {
        let old = (0..100).map(|i| format!("line {i}\n")).collect::<String>();
        let new = old.replace("line 50\n", "replacement\n");
        let DiffRenderPolicy::Inline(lines) = render_policy(Some(&old), Some(&new), false, false)
        else {
            panic!("inline diff");
        };
        let compact = diff_hunk_rows(&lines, &std::collections::HashSet::new());
        assert!(compact.len() < 12);
        assert!(compact
            .iter()
            .any(|row| matches!(row, DiffHunkRow::Gap { .. })));
        let expanded = compact
            .iter()
            .filter_map(|row| match row {
                DiffHunkRow::Gap { start, .. } => Some(*start),
                _ => None,
            })
            .collect();
        assert_eq!(diff_hunk_rows(&lines, &expanded).len(), lines.len());
    }
    #[test]
    fn ses_8_split_rows_pair_replacements() {
        let DiffRenderPolicy::Inline(lines) =
            render_policy(Some("a\nb\nc\n"), Some("a\nx\nc\n"), false, false)
        else {
            panic!("inline diff");
        };
        let paired = pair_diff_rows(&lines);
        assert_eq!(paired.len(), 3);
        assert_eq!(paired[1].0.as_ref().unwrap().text, "b");
        assert_eq!(paired[1].1.as_ref().unwrap().text, "x");
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffHunkRow {
    Line(usize),
    Gap { start: usize, end: usize },
}

pub fn diff_hunk_rows(
    lines: &[DiffLine],
    expanded: &std::collections::HashSet<usize>,
) -> Vec<DiffHunkRow> {
    let mut visible = vec![false; lines.len()];
    for (index, line) in lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.kind != DiffLineKind::Context)
    {
        let _ = line;
        visible[index.saturating_sub(3)..(index + 4).min(lines.len())].fill(true);
    }
    let mut rows = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if visible[index] {
            rows.push(DiffHunkRow::Line(index));
            index += 1;
        } else {
            let start = index;
            while index < lines.len() && !visible[index] {
                index += 1;
            }
            if expanded.contains(&start) {
                rows.extend((start..index).map(DiffHunkRow::Line));
            } else {
                rows.push(DiffHunkRow::Gap { start, end: index });
            }
        }
    }
    rows
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxSpan {
    pub range: std::ops::Range<usize>,
    pub color: u32,
}

/// The grammar that colours `path`: by extension, then by file name, then by
/// the extensions and names the bundled grammars do not list but read well
/// with one they do (TypeScript as JavaScript), then by the first line (a
/// shebang). Plain text when nothing matches.
fn resolve_syntax<'a>(
    syntaxes: &'a syntect::parsing::SyntaxSet,
    path: &str,
    content: &str,
) -> &'a syntect::parsing::SyntaxReference {
    let file = std::path::Path::new(path);
    let name = file
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let dotless = name.trim_start_matches('.');
    let candidates = [
        file.extension().and_then(|extension| extension.to_str()),
        Some(name),
        Some(dotless),
        dotless.split('.').next(),
    ];
    let by_token = |token: &str| {
        let lower = token.to_ascii_lowercase();
        syntaxes
            .find_syntax_by_extension(token)
            .or_else(|| syntaxes.find_syntax_by_extension(&lower))
            .or_else(|| {
                syntax_alias(&lower).and_then(|alias| syntaxes.find_syntax_by_extension(alias))
            })
    };
    candidates
        .into_iter()
        .flatten()
        .filter(|token| !token.is_empty())
        .find_map(by_token)
        .or_else(|| {
            let first = content.lines().next()?;
            syntaxes
                .find_syntax_by_first_line(first)
                .or_else(|| shebang_interpreter(first).and_then(by_token))
        })
        .unwrap_or_else(|| syntaxes.find_syntax_plain_text())
}

/// A bundled grammar's extension for a file kind it has no grammar of.
fn syntax_alias(token: &str) -> Option<&'static str> {
    Some(match token {
        "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "mts" | "cts" | "node" | "deno" | "bun"
        | "ts-node" => "js",
        "mdx" | "markdown" | "mdown" => "md",
        "jsonl" | "jsonc" | "json5" | "ndjson" | "geojson" | "webmanifest" => "json",
        "yml" => "yaml",
        "zsh" | "bash" | "dash" | "ksh" | "fish" | "env" | "envrc" | "dockerfile"
        | "containerfile" | "gitignore" | "dockerignore" | "npmrc" | "zshrc" | "bashrc"
        | "profile" => "sh",
        // `#` comments and triple-quoted strings, as Python has them.
        "toml" | "gql" | "graphql" | "python" | "python3" => "py",
        // `func` and `var`, `//` and `/* */`.
        "swift" => "go",
        // `val`, `var`, classes and string templates.
        "kt" | "kts" => "scala",
        "vue" | "svelte" | "astro" | "htm" => "html",
        "ruby" => "rb",
        "perl" => "pl",
        _ => return None,
    })
}

/// The program a `#!` line runs, past `env` and its flags.
fn shebang_interpreter(first_line: &str) -> Option<&str> {
    let mut words = first_line.strip_prefix("#!")?.split_whitespace();
    let program = words.next()?.rsplit('/').next()?;
    if program != "env" {
        return Some(program);
    }
    words.find(|word| !word.starts_with('-') && !word.contains('='))
}

pub fn syntax_lines(path: &str, content: &str, dark: bool) -> Vec<Vec<SyntaxSpan>> {
    use std::sync::OnceLock;
    use syntect::{easy::HighlightLines, highlighting::ThemeSet, parsing::SyntaxSet};
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    let syntaxes = SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines);
    let themes = THEMES.get_or_init(ThemeSet::load_defaults);
    let syntax = resolve_syntax(syntaxes, path, content);
    let theme = &themes.themes[if dark {
        "base16-ocean.dark"
    } else {
        "InspiredGitHub"
    }];
    let mut highlighter = HighlightLines::new(syntax, theme);
    content
        .split_inclusive('\n')
        .map(|line| {
            let mut offset = 0;
            highlighter
                .highlight_line(line, syntaxes)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|(style, text)| {
                    let start = offset;
                    offset += text.len();
                    let end = offset.min(line.trim_end_matches(['\r', '\n']).len());
                    (start < end).then_some(SyntaxSpan {
                        range: start..end,
                        color: u32::from(style.foreground.r) << 16
                            | u32::from(style.foreground.g) << 8
                            | u32::from(style.foreground.b),
                    })
                })
                .collect()
        })
        .collect()
}

/// Monospace cells a line of code takes: a tab is four, East Asian wide
/// characters and emoji two, everything else one.
pub fn code_columns(text: &str) -> usize {
    text.chars()
        .map(|c| match u32::from(c) {
            0x09 => 4,
            0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE30..=0xFE4F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1F64F
            | 0x1F900..=0x1F9FF
            | 0x20000..=0x3FFFD => 2,
            _ => 1,
        })
        .sum()
}

/// One hunk of a tool's patch as the transcript shows it: rows of code with
/// their line numbers, without the patch's file headers or range line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchHunk {
    /// The enclosing scope a range line names after its second `@@`.
    pub heading: Option<String>,
    pub lines: Vec<DiffLine>,
}

impl PatchHunk {
    /// The hunk's code, a row per line: what the card selects and copies.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                text.push('\n');
            }
            text.push_str(&line.text);
        }
        text
    }

    /// Whether a quiet divider goes above the hunk: between hunks always,
    /// above the first only to name the scope it opens in, never when it
    /// starts at the top of the file.
    pub fn divided(&self, index: usize) -> bool {
        index > 0
            || (self.heading.is_some()
                && self
                    .lines
                    .first()
                    .and_then(|line| line.new_line.or(line.old_line))
                    .is_some_and(|line| line > 1))
    }
}

/// Lines git and `diff -u` print about a file rather than its contents. Only
/// outside a hunk's counted rows: inside one, `--- x` is a deleted `-- x`.
const PATCH_FILE_HEADERS: [&str; 15] = [
    "diff ",
    "index ",
    "--- ",
    "+++ ",
    "old mode ",
    "new mode ",
    "new file mode ",
    "deleted file mode ",
    "similarity index ",
    "dissimilarity index ",
    "rename from ",
    "rename to ",
    "copy from ",
    "copy to ",
    "Binary files ",
];

/// `@@ -old[,count] +new[,count] @@ heading`: starts, counts and heading.
fn hunk_range(line: &str) -> Option<(usize, usize, usize, usize, Option<String>)> {
    let rest = line.strip_prefix("@@ ")?;
    let (ranges, heading) = rest.split_once(" @@")?;
    let (old, new) = ranges.split_once(' ')?;
    let range = |text: &str| -> Option<(usize, usize)> {
        match text.split_once(',') {
            Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
            None => Some((text.parse().ok()?, 1)),
        }
    };
    let (old_start, old_count) = range(old.strip_prefix('-')?)?;
    let (new_start, new_count) = range(new.strip_prefix('+')?)?;
    let heading = heading.trim();
    Some((
        old_start,
        old_count,
        new_start,
        new_count,
        (!heading.is_empty()).then(|| heading.to_owned()),
    ))
}

/// The hunk being read: where its next rows fall and how many it promised.
struct OpenHunk {
    hunk: PatchHunk,
    old: usize,
    new: usize,
    numbered: bool,
    /// Rows the range line promised and not yet read, None when it gave no
    /// counts (a bare `@@`, or rows before any range line).
    left: Option<(usize, usize)>,
}

impl OpenHunk {
    fn counting(&self) -> bool {
        self.left.is_some_and(|(old, new)| old > 0 || new > 0)
    }

    fn push(&mut self, kind: DiffLineKind, text: &str) {
        let on_old = kind != DiffLineKind::Addition;
        let on_new = kind != DiffLineKind::Deletion;
        let number = |at: &mut usize, on: bool| {
            on.then(|| {
                *at += 1;
                *at - 1
            })
        };
        let old_line = number(&mut self.old, on_old).filter(|_| self.numbered);
        let new_line = number(&mut self.new, on_new).filter(|_| self.numbered);
        if let Some((old, new)) = &mut self.left {
            *old = old.saturating_sub(usize::from(on_old));
            *new = new.saturating_sub(usize::from(on_new));
        }
        self.hunk.lines.push(DiffLine {
            kind,
            old_line,
            new_line,
            text: text.to_owned(),
        });
    }

    fn finish(mut self, hunks: &mut Vec<PatchHunk>) {
        // A row the patch's trailing blank line made, where nothing counted it.
        if self.left.is_none() {
            while self
                .hunk
                .lines
                .last()
                .is_some_and(|line| line.kind == DiffLineKind::Context && line.text.is_empty())
            {
                self.hunk.lines.pop();
            }
        }
        if !self.hunk.lines.is_empty() {
            hunks.push(self.hunk);
        }
    }
}

/// The hunks of a unified diff, one or several files, with each row's old
/// and new line numbers. File headers and `\ No newline at end of file` are
/// dropped. A patch without range lines (`-one\n+three`) is one hunk without
/// numbers, as is every hunk when the tool says its numbers are unreliable.
pub fn parse_unified_diff(patch: &str, has_line_numbers: bool) -> Vec<PatchHunk> {
    let mut hunks = Vec::new();
    let mut open: Option<OpenHunk> = None;
    for line in patch.lines() {
        let counting = open.as_ref().is_some_and(OpenHunk::counting);
        if line.starts_with("@@") {
            if let Some(hunk) = open.take() {
                hunk.finish(&mut hunks);
            }
            let range = hunk_range(line);
            let heading = match &range {
                Some((.., heading)) => heading.clone(),
                // A bare `@@ context` line, as `apply_patch` writes it.
                None => Some(line.trim_start_matches('@').trim().to_owned())
                    .filter(|heading| !heading.is_empty()),
            };
            open = Some(OpenHunk {
                hunk: PatchHunk {
                    heading,
                    lines: Vec::new(),
                },
                old: range.as_ref().map_or(1, |range| range.0),
                new: range.as_ref().map_or(1, |range| range.2),
                numbered: has_line_numbers && range.is_some(),
                left: range.map(|(_, old, _, new, _)| (old, new)),
            });
            continue;
        }
        if line.starts_with('\\') {
            continue;
        }
        if !counting
            && PATCH_FILE_HEADERS
                .iter()
                .any(|header| line.starts_with(header))
        {
            if line.starts_with("diff ") {
                if let Some(hunk) = open.take() {
                    hunk.finish(&mut hunks);
                }
            }
            continue;
        }
        let (kind, text) = match line.chars().next() {
            Some('+') => (DiffLineKind::Addition, &line[1..]),
            Some('-') => (DiffLineKind::Deletion, &line[1..]),
            Some(' ') => (DiffLineKind::Context, &line[1..]),
            // An editor that trims trailing spaces leaves a blank context row empty.
            None if counting || open.as_ref().is_some_and(|hunk| hunk.left.is_none()) => {
                (DiffLineKind::Context, "")
            }
            _ if counting => (DiffLineKind::Context, line),
            _ => continue,
        };
        open.get_or_insert_with(|| OpenHunk {
            hunk: PatchHunk {
                heading: None,
                lines: Vec::new(),
            },
            old: 1,
            new: 1,
            numbered: false,
            left: None,
        })
        .push(kind, text);
    }
    if let Some(hunk) = open {
        hunk.finish(&mut hunks);
    }
    hunks
}

/// A written file as one hunk of additions numbered from the first line.
pub fn written_file_hunk(content: &str) -> PatchHunk {
    PatchHunk {
        heading: None,
        lines: content
            .lines()
            .enumerate()
            .map(|(index, text)| DiffLine {
                kind: DiffLineKind::Addition,
                old_line: None,
                new_line: Some(index + 1),
                text: text.to_owned(),
            })
            .collect(),
    }
}

/// The rows a file change shows; a deletion or a rename shows none.
pub fn file_change_hunks(change: &backend_protocol::FileChange) -> Vec<PatchHunk> {
    match change {
        backend_protocol::FileChange::Edit {
            unified_diff,
            has_line_numbers,
        } => parse_unified_diff(unified_diff, *has_line_numbers),
        backend_protocol::FileChange::Write { content } => vec![written_file_hunk(content)],
        backend_protocol::FileChange::Delete | backend_protocol::FileChange::Rename { .. } => {
            Vec::new()
        }
    }
}

/// A hunk with its code coloured: spans index into [`PatchHunk::text`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightedHunk {
    pub hunk: PatchHunk,
    pub text: String,
    pub spans: Vec<SyntaxSpan>,
}

/// Whether rows begin inside a `/* … */` comment whose opening is above
/// them: they read as its continuation (` * …`) up to a row that closes it.
fn opens_inside_block_comment(rows: &[&str]) -> bool {
    for row in rows {
        let row = row.trim_start();
        if row.contains("/*") || !row.starts_with('*') {
            return false;
        }
        if row.contains("*/") {
            return true;
        }
    }
    false
}

/// Colours each hunk's rows as code: the old side (context and deletions)
/// and the new side (context and additions) are highlighted as the two
/// continuous texts they were, so a row inside a block comment or a template
/// string keeps the colour the file gives it.
pub fn highlight_hunks(path: &str, hunks: Vec<PatchHunk>, dark: bool) -> Vec<HighlightedHunk> {
    hunks
        .into_iter()
        .map(|hunk| {
            let side = |skip: DiffLineKind| {
                let rows = hunk
                    .lines
                    .iter()
                    .filter(|line| line.kind != skip)
                    .map(|line| line.text.as_str())
                    .collect::<Vec<_>>();
                // A hunk that starts inside a doc comment is read after the
                // comment's opening, which lies above it in the file.
                let opened = opens_inside_block_comment(&rows);
                let mut text = String::from(if opened { "/*\n" } else { "" });
                for row in rows {
                    text.push_str(row);
                    text.push('\n');
                }
                syntax_lines(path, &text, dark)
                    .into_iter()
                    .skip(usize::from(opened))
            };
            let (mut old, mut new) = (side(DiffLineKind::Addition), side(DiffLineKind::Deletion));
            let text = hunk.text();
            let mut spans = Vec::new();
            let mut offset = 0;
            for line in &hunk.lines {
                let row = match line.kind {
                    DiffLineKind::Context => {
                        old.next();
                        new.next()
                    }
                    DiffLineKind::Deletion => old.next(),
                    DiffLineKind::Addition => new.next(),
                };
                spans.extend(row.into_iter().flatten().map(|span| SyntaxSpan {
                    range: span.range.start + offset..span.range.end + offset,
                    color: span.color,
                }));
                offset += line.text.len() + 1;
            }
            HighlightedHunk { hunk, text, spans }
        })
        .collect()
}

/// Least recently used values under a fixed count, for renders repeated
/// every frame of a scroll.
struct Lru<K, V> {
    capacity: usize,
    entries: std::collections::VecDeque<(K, V)>,
}

impl<K: PartialEq, V: Clone> Lru<K, V> {
    const fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: std::collections::VecDeque::new(),
        }
    }

    fn get_or_insert_with(&mut self, key: K, make: impl FnOnce(&K) -> V) -> V {
        if let Some(index) = self.entries.iter().position(|(cached, _)| *cached == key) {
            let entry = self.entries.remove(index).expect("position is in range");
            let value = entry.1.clone();
            self.entries.push_back(entry);
            return value;
        }
        let value = make(&key);
        self.entries.push_back((key, value.clone()));
        while self.entries.len() > self.capacity {
            self.entries.pop_front();
        }
        value
    }
}

/// What a transcript file change's colours depend on.
#[derive(PartialEq)]
struct PatchKey {
    path: String,
    change: backend_protocol::FileChange,
    dark: bool,
}

pub struct RenderedDiff {
    pub policy: DiffRenderPolicy,
    pub old_syntax: Vec<Vec<SyntaxSpan>>,
    pub new_syntax: Vec<Vec<SyntaxSpan>>,
}

pub struct DiffCache {
    entries: Lru<(backend_protocol::WorkingDiffEntry, bool), std::sync::Arc<RenderedDiff>>,
    patches: Lru<PatchKey, std::sync::Arc<[HighlightedHunk]>>,
}

impl Default for DiffCache {
    fn default() -> Self {
        Self {
            entries: Lru::new(32),
            patches: Lru::new(64),
        }
    }
}

impl DiffCache {
    pub fn get(
        &mut self,
        entry: &backend_protocol::WorkingDiffEntry,
        dark: bool,
    ) -> std::sync::Arc<RenderedDiff> {
        self.entries
            .get_or_insert_with((entry.clone(), dark), |(entry, dark)| {
                std::sync::Arc::new(render_working_diff(entry, *dark))
            })
    }

    /// A transcript file change's hunks, coloured once per change and theme.
    pub fn patch(
        &mut self,
        path: &str,
        change: &backend_protocol::FileChange,
        dark: bool,
    ) -> std::sync::Arc<[HighlightedHunk]> {
        let key = PatchKey {
            path: path.to_owned(),
            change: change.clone(),
            dark,
        };
        self.patches.get_or_insert_with(key, |key| {
            highlight_hunks(&key.path, file_change_hunks(&key.change), key.dark).into()
        })
    }
}

fn render_working_diff(entry: &backend_protocol::WorkingDiffEntry, dark: bool) -> RenderedDiff {
    let policy = render_policy(
        entry.diff.old_content.as_deref(),
        entry.diff.new_content.as_deref(),
        entry.diff.is_binary,
        entry.diff.content_omitted,
    );
    let (old_syntax, new_syntax) = if matches!(policy, DiffRenderPolicy::Inline(_)) {
        (
            syntax_lines(
                &entry.path,
                entry.diff.old_content.as_deref().unwrap_or_default(),
                dark,
            ),
            syntax_lines(
                &entry.path,
                entry.diff.new_content.as_deref().unwrap_or_default(),
                dark,
            ),
        )
    } else {
        (Vec::new(), Vec::new())
    };
    RenderedDiff {
        policy,
        old_syntax,
        new_syntax,
    }
}

#[cfg(test)]
mod transcript_patch_tests {
    use super::*;

    fn rows(hunk: &PatchHunk) -> Vec<(DiffLineKind, Option<usize>, Option<usize>, &str)> {
        hunk.lines
            .iter()
            .map(|line| (line.kind, line.old_line, line.new_line, line.text.as_str()))
            .collect()
    }

    #[test]
    fn file_headers_are_dropped_and_dashes_inside_a_hunk_are_code() {
        let patch = "diff --git a/x.mjs b/x.mjs\nindex 1234..5678 100644\n\
                     --- a//Users/me/x.mjs\n+++ b//Users/me/x.mjs\n\
                     @@ -1,4 +1,4 @@\n context\n--- i;\n+++ i;\n--flag\n++bar\n tail\n\
                     \\ No newline at end of file\n";
        let hunks = parse_unified_diff(patch, true);
        assert_eq!(hunks.len(), 1);
        assert_eq!(
            rows(&hunks[0]),
            vec![
                (DiffLineKind::Context, Some(1), Some(1), "context"),
                (DiffLineKind::Deletion, Some(2), None, "-- i;"),
                (DiffLineKind::Addition, None, Some(2), "++ i;"),
                (DiffLineKind::Deletion, Some(3), None, "-flag"),
                (DiffLineKind::Addition, None, Some(3), "+bar"),
                (DiffLineKind::Context, Some(4), Some(4), "tail"),
            ]
        );
        assert_eq!(hunks[0].text(), "context\n-- i;\n++ i;\n-flag\n+bar\ntail");
    }

    #[test]
    fn every_hunk_numbers_its_rows_from_its_range_line() {
        let patch = "--- a/src/lib.rs\n+++ b/src/lib.rs\n\
                     @@ -10,3 +10,4 @@ fn render()\n keep\n-old\n+new\n+more\n end\n\
                     @@ -40,2 +41,1 @@ impl Shell\n-gone\n stay\n";
        let hunks = parse_unified_diff(patch, true);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].heading.as_deref(), Some("fn render()"));
        assert_eq!(
            rows(&hunks[0]),
            vec![
                (DiffLineKind::Context, Some(10), Some(10), "keep"),
                (DiffLineKind::Deletion, Some(11), None, "old"),
                (DiffLineKind::Addition, None, Some(11), "new"),
                (DiffLineKind::Addition, None, Some(12), "more"),
                (DiffLineKind::Context, Some(12), Some(13), "end"),
            ]
        );
        assert_eq!(hunks[1].heading.as_deref(), Some("impl Shell"));
        assert_eq!(
            rows(&hunks[1]),
            vec![
                (DiffLineKind::Deletion, Some(40), None, "gone"),
                (DiffLineKind::Context, Some(41), Some(41), "stay"),
            ]
        );
        assert!(
            hunks[0].divided(0),
            "a first hunk below line 1 names its scope"
        );
        assert!(hunks[1].divided(1));
    }

    #[test]
    fn a_first_hunk_at_the_top_of_the_file_has_no_divider() {
        let hunks = parse_unified_diff("@@ -1,2 +1,2 @@ heading\n-a\n+b\n c\n", true);
        assert!(!hunks[0].divided(0));
        let hunks = parse_unified_diff("@@ -5,1 +5,1 @@\n-a\n+b\n", true);
        assert!(!hunks[0].divided(0), "nothing to name without a heading");
    }

    #[test]
    fn a_patch_without_range_lines_is_one_unnumbered_hunk() {
        let hunks = parse_unified_diff("-one\n+three", false);
        assert_eq!(
            rows(&hunks[0]),
            vec![
                (DiffLineKind::Deletion, None, None, "one"),
                (DiffLineKind::Addition, None, None, "three"),
            ]
        );
        assert!(parse_unified_diff("", true).is_empty());
        assert!(parse_unified_diff("--- a/x\n+++ b/x\n", true).is_empty());
    }

    #[test]
    fn unreliable_numbers_are_not_shown() {
        let hunks = parse_unified_diff("--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n", false);
        assert!(hunks[0]
            .lines
            .iter()
            .all(|line| line.old_line.is_none() && line.new_line.is_none()));
        assert_eq!(hunks[0].text(), "a\nb\nc");
    }

    #[test]
    fn a_bare_range_line_opens_a_hunk_named_by_its_context() {
        let hunks = parse_unified_diff("@@ class Foo\n-a\n+b\n\n", true);
        assert_eq!(hunks[0].heading.as_deref(), Some("class Foo"));
        assert_eq!(
            hunks[0].lines.len(),
            2,
            "the trailing blank line is not a row"
        );
    }

    #[test]
    fn a_blank_row_inside_a_counted_hunk_is_context() {
        let hunks = parse_unified_diff("@@ -3,3 +3,3 @@\n a\n\n-b\n+c\n", true);
        assert_eq!(
            rows(&hunks[0]),
            vec![
                (DiffLineKind::Context, Some(3), Some(3), "a"),
                (DiffLineKind::Context, Some(4), Some(4), ""),
                (DiffLineKind::Deletion, Some(5), None, "b"),
                (DiffLineKind::Addition, None, Some(5), "c"),
            ]
        );
    }

    #[test]
    fn a_written_file_is_numbered_additions() {
        let hunk = written_file_hunk("one\n\ntwo\n");
        assert_eq!(
            rows(&hunk),
            vec![
                (DiffLineKind::Addition, None, Some(1), "one"),
                (DiffLineKind::Addition, None, Some(2), ""),
                (DiffLineKind::Addition, None, Some(3), "two"),
            ]
        );
    }

    fn syntax_name(path: &str, content: &str) -> String {
        let syntaxes = syntect::parsing::SyntaxSet::load_defaults_newlines();
        resolve_syntax(&syntaxes, path, content).name.clone()
    }

    #[test]
    fn modern_extensions_resolve_to_a_grammar() {
        for path in [
            "radar/parsers.mjs",
            "a.cjs",
            "a.jsx",
            "a.ts",
            "a.tsx",
            "a.mts",
            "a.cts",
        ] {
            assert_eq!(syntax_name(path, ""), "JavaScript", "{path}");
        }
        assert_eq!(syntax_name("a.mdx", ""), "Markdown");
        assert_eq!(syntax_name("a.jsonl", ""), "JSON");
        assert_eq!(syntax_name("a.jsonc", ""), "JSON");
        assert_eq!(syntax_name("a.yml", ""), "YAML");
        assert_eq!(syntax_name("Cargo.toml", ""), "Python");
        assert_eq!(syntax_name("schema.graphql", ""), "Python");
        assert_eq!(syntax_name("App.swift", ""), "Go");
        assert_eq!(syntax_name("Main.kt", ""), "Scala");
        assert_eq!(syntax_name("App.vue", ""), "HTML");
        for path in ["run.zsh", "run.bash", ".env", ".env.local", "Dockerfile"] {
            assert_eq!(syntax_name(path, ""), "Bourne Again Shell (bash)", "{path}");
        }
        assert_eq!(syntax_name("src/lib.rs", ""), "Rust");
        assert_eq!(syntax_name("notes", "plain words"), "Plain Text");
    }

    #[test]
    fn a_shebang_names_the_grammar_of_a_file_without_an_extension() {
        assert_eq!(
            syntax_name("bin/serve", "#!/usr/bin/env node\n"),
            "JavaScript"
        );
        assert_eq!(
            syntax_name("bin/run", "#!/usr/bin/env -S deno run\n"),
            "JavaScript"
        );
        assert_eq!(syntax_name("bin/tool", "#!/usr/bin/python3\n"), "Python");
        assert_eq!(
            syntax_name("bin/setup", "#!/bin/zsh\n"),
            "Bourne Again Shell (bash)"
        );
    }

    #[test]
    fn mjs_and_ts_rows_are_coloured_as_code() {
        for path in ["parsers.mjs", "index.ts"] {
            let lines = syntax_lines(path, "export function decodeNextRsc(html) {\n", false);
            let colors = lines[0]
                .iter()
                .map(|span| span.color)
                .collect::<std::collections::HashSet<_>>();
            assert!(colors.len() > 1, "{path} stays one colour: {lines:?}");
        }
    }

    #[test]
    fn hunk_rows_keep_the_colours_of_their_own_side() {
        let patch = "@@ -1,4 +1,4 @@\n /**\n- * old words\n+ * new words\n  */\n";
        let [highlighted] = highlight_hunks("parsers.mjs", parse_unified_diff(patch, true), false)
            .try_into()
            .unwrap();
        assert_eq!(highlighted.text, "/**\n * old words\n * new words\n */");
        let colour_at = |needle: &str| {
            let at = highlighted.text.find(needle).unwrap();
            highlighted
                .spans
                .iter()
                .find(|span| span.range.contains(&at))
                .map(|span| span.color)
        };
        let file = syntax_lines("parsers.mjs", "/**\n * old words\n */\n", false);
        let comment = file[1]
            .iter()
            .find(|span| span.range.contains(&3))
            .map(|span| span.color);
        assert!(comment.is_some());
        assert_eq!(
            colour_at("old words"),
            comment,
            "a deleted row inside the comment"
        );
        assert_eq!(
            colour_at("new words"),
            comment,
            "an added row inside the comment"
        );
        assert!(highlighted
            .spans
            .iter()
            .all(|span| span.range.end <= highlighted.text.len()));
    }

    #[test]
    fn a_hunk_that_starts_inside_a_doc_comment_reads_as_comment() {
        let patch =
            "@@ -2,4 +2,4 @@\n * Zero-dependency parsers for:\n- * - old\n+ * - new\n */\n \n";
        let [highlighted] = highlight_hunks("parsers.mjs", parse_unified_diff(patch, true), false)
            .try_into()
            .unwrap();
        let file = syntax_lines(
            "parsers.mjs",
            "/**\n * Zero-dependency parsers for:\n */\n",
            false,
        );
        let in_file = " * Zero-dependency parsers for:".find("for:").unwrap();
        let comment = file[1]
            .iter()
            .find(|span| span.range.contains(&in_file))
            .map(|span| span.color);
        let at = highlighted.text.find("for:").unwrap();
        assert_eq!(
            highlighted
                .spans
                .iter()
                .find(|span| span.range.contains(&at))
                .map(|span| span.color),
            comment,
            "`for` inside the comment is not a keyword"
        );
        assert!(!opens_inside_block_comment(&["/**", " * a", " */"]));
        assert!(!opens_inside_block_comment(&["const a = b * c;"]));
        assert!(
            !opens_inside_block_comment(&[" * a", " * b"]),
            "no close seen"
        );
    }

    #[test]
    fn code_columns_count_tabs_and_wide_characters() {
        assert_eq!(code_columns("let a = 1;"), 10);
        assert_eq!(code_columns("\tx"), 5);
        assert_eq!(code_columns("変更 ok"), 7);
    }

    #[test]
    fn a_change_is_coloured_once_per_theme() {
        let mut cache = DiffCache::default();
        let change = backend_protocol::FileChange::Edit {
            unified_diff: "@@ -1 +1 @@\n-a\n+b\n".into(),
            has_line_numbers: true,
        };
        let first = cache.patch("a.rs", &change, false);
        assert!(std::sync::Arc::ptr_eq(
            &first,
            &cache.patch("a.rs", &change, false)
        ));
        assert!(!std::sync::Arc::ptr_eq(
            &first,
            &cache.patch("a.rs", &change, true)
        ));
        for index in 0..100 {
            let other = backend_protocol::FileChange::Write {
                content: format!("{index}"),
            };
            cache.patch("b.rs", &other, false);
        }
        assert!(cache.patches.entries.len() <= 64);
        assert!(!std::sync::Arc::ptr_eq(
            &first,
            &cache.patch("a.rs", &change, false)
        ));
    }
}
