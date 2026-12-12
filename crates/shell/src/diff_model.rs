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

#[derive(Clone)]
pub struct SyntaxSpan {
    pub range: std::ops::Range<usize>,
    pub color: u32,
}

pub fn syntax_lines(path: &str, content: &str, dark: bool) -> Vec<Vec<SyntaxSpan>> {
    use std::sync::OnceLock;
    use syntect::{easy::HighlightLines, highlighting::ThemeSet, parsing::SyntaxSet};
    static SYNTAXES: OnceLock<SyntaxSet> = OnceLock::new();
    static THEMES: OnceLock<ThemeSet> = OnceLock::new();
    let syntaxes = SYNTAXES.get_or_init(SyntaxSet::load_defaults_newlines);
    let themes = THEMES.get_or_init(ThemeSet::load_defaults);
    let extension = std::path::Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or_default();
    let syntax = syntaxes
        .find_syntax_by_extension(extension)
        .unwrap_or_else(|| syntaxes.find_syntax_plain_text());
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

pub struct RenderedDiff {
    pub policy: DiffRenderPolicy,
    pub old_syntax: Vec<Vec<SyntaxSpan>>,
    pub new_syntax: Vec<Vec<SyntaxSpan>>,
}

#[derive(Default)]
pub struct DiffCache {
    entries: std::collections::VecDeque<(
        backend_protocol::WorkingDiffEntry,
        bool,
        std::sync::Arc<RenderedDiff>,
    )>,
}

impl DiffCache {
    pub fn get(
        &mut self,
        entry: &backend_protocol::WorkingDiffEntry,
        dark: bool,
    ) -> std::sync::Arc<RenderedDiff> {
        if let Some(index) = self
            .entries
            .iter()
            .position(|(cached, cached_dark, _)| cached == entry && *cached_dark == dark)
        {
            let item = self.entries.remove(index).unwrap();
            let result = item.2.clone();
            self.entries.push_back(item);
            return result;
        }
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
        let result = std::sync::Arc::new(RenderedDiff {
            policy,
            old_syntax,
            new_syntax,
        });
        self.entries
            .push_back((entry.clone(), dark, result.clone()));
        while self.entries.len() > 32 {
            self.entries.pop_front();
        }
        result
    }
}
