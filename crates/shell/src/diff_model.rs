const MAX_INLINE_BYTES: usize = 512 * 1024;
const MAX_TRACE_CELLS: usize = 8_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Addition,
    Deletion,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffRenderPolicy {
    Inline(Vec<DiffLine>),
    Equal,
    Binary,
    Omitted,
    TooLarge,
}

/// What an open file is compared against for its change markers: the base
/// version from the diff the user sees for this scope (uncommitted changes in
/// a project, the session's changes in a worktree).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangeBase {
    /// The diff has not loaded yet; show no markers rather than wrong ones.
    Unknown,
    /// Not in the diff: the file on disk is its own base.
    Unchanged,
    Changed(String),
    /// In the diff but without comparable text (binary, too large).
    Unavailable,
}

pub fn resolve_change_base(
    path: &str,
    diffs: &[backend_protocol::WorkingDiffEntry],
    is_loading: bool,
) -> ChangeBase {
    let target = path.trim_start_matches('/');
    let Some(entry) = diffs
        .iter()
        .find(|entry| entry.path.trim_start_matches('/') == target)
    else {
        return if is_loading {
            ChangeBase::Unknown
        } else {
            ChangeBase::Unchanged
        };
    };
    if entry.diff.is_binary || entry.diff.content_omitted {
        return ChangeBase::Unavailable;
    }
    ChangeBase::Changed(entry.diff.old_content.clone().unwrap_or_default())
}

/// The text to mark changes against, given the file as last read from disk.
pub fn change_base_text(base: ChangeBase, disk_text: Option<&str>) -> Option<String> {
    match base {
        ChangeBase::Changed(text) => Some(text),
        ChangeBase::Unchanged => disk_text.map(str::to_string),
        ChangeBase::Unknown | ChangeBase::Unavailable => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Edit {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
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
    if old.len().saturating_add(new.len()) > MAX_INLINE_BYTES {
        return DiffRenderPolicy::TooLarge;
    }
    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let edits = myers_edits(&old_lines, &new_lines)
        .unwrap_or_else(|| bounded_fallback_edits(&old_lines, &new_lines));
    let mut old_number = 1usize;
    let mut new_number = 1usize;
    let rows = edits
        .into_iter()
        .map(|edit| match edit {
            Edit::Equal(old_index, _) => {
                let row = DiffLine {
                    kind: DiffLineKind::Context,
                    old_line: Some(old_number),
                    new_line: Some(new_number),
                    text: old_lines[old_index].to_string(),
                };
                old_number += 1;
                new_number += 1;
                row
            }
            Edit::Delete(old_index) => {
                let row = DiffLine {
                    kind: DiffLineKind::Deletion,
                    old_line: Some(old_number),
                    new_line: None,
                    text: old_lines[old_index].to_string(),
                };
                old_number += 1;
                row
            }
            Edit::Insert(new_index) => {
                let row = DiffLine {
                    kind: DiffLineKind::Addition,
                    old_line: None,
                    new_line: Some(new_number),
                    text: new_lines[new_index].to_string(),
                };
                new_number += 1;
                row
            }
        })
        .collect();
    DiffRenderPolicy::Inline(rows)
}

fn split_lines(content: &str) -> Vec<&str> {
    if content.is_empty() {
        Vec::new()
    } else {
        content.lines().collect()
    }
}

fn myers_edits(old: &[&str], new: &[&str]) -> Option<Vec<Edit>> {
    let n = isize::try_from(old.len()).ok()?;
    let m = isize::try_from(new.len()).ok()?;
    let max = usize::try_from(n + m).ok()?;
    let offset = isize::try_from(max + 1).ok()?;
    let mut frontier = vec![-1isize; max.saturating_mul(2).saturating_add(3)];
    frontier[usize::try_from(offset + 1).ok()?] = 0;
    let mut trace = Vec::new();

    for depth in 0..=max {
        if trace.len().saturating_add(1).saturating_mul(frontier.len()) > MAX_TRACE_CELLS {
            return None;
        }
        trace.push(frontier.clone());
        let depth = isize::try_from(depth).ok()?;
        let mut diagonal = -depth;
        while diagonal <= depth {
            let index = usize::try_from(offset + diagonal).ok()?;
            let down = diagonal == -depth
                || (diagonal != depth && frontier[index - 1] < frontier[index + 1]);
            let mut x = if down {
                frontier[index + 1]
            } else {
                frontier[index - 1] + 1
            };
            let mut y = x - diagonal;
            while x < n && y < m && old[usize::try_from(x).ok()?] == new[usize::try_from(y).ok()?] {
                x += 1;
                y += 1;
            }
            frontier[index] = x;
            if x >= n && y >= m {
                return backtrack(&trace, old.len(), new.len(), offset);
            }
            diagonal += 2;
        }
    }
    None
}

fn backtrack(
    trace: &[Vec<isize>],
    old_len: usize,
    new_len: usize,
    offset: isize,
) -> Option<Vec<Edit>> {
    let mut x = isize::try_from(old_len).ok()?;
    let mut y = isize::try_from(new_len).ok()?;
    let mut edits = Vec::with_capacity(old_len.saturating_add(new_len));

    for depth in (0..trace.len()).rev() {
        let frontier = &trace[depth];
        let depth_i = isize::try_from(depth).ok()?;
        let diagonal = x - y;
        let index = usize::try_from(offset + diagonal).ok()?;
        let previous_diagonal = if diagonal == -depth_i
            || (diagonal != depth_i && frontier[index - 1] < frontier[index + 1])
        {
            diagonal + 1
        } else {
            diagonal - 1
        };
        let previous_x = frontier[usize::try_from(offset + previous_diagonal).ok()?].max(0);
        let previous_y = previous_x - previous_diagonal;

        while x > previous_x && y > previous_y {
            x -= 1;
            y -= 1;
            edits.push(Edit::Equal(
                usize::try_from(x).ok()?,
                usize::try_from(y).ok()?,
            ));
        }
        if depth == 0 {
            break;
        }
        if x == previous_x {
            y -= 1;
            edits.push(Edit::Insert(usize::try_from(y).ok()?));
        } else {
            x -= 1;
            edits.push(Edit::Delete(usize::try_from(x).ok()?));
        }
    }
    edits.reverse();
    Some(edits)
}

/// Memory-safe degradation for adversarial completely different files. It
/// preserves exact common prefix/suffix and represents only the unmatched
/// middle as delete+insert, avoiding a UI freeze while retaining every line.
fn bounded_fallback_edits(old: &[&str], new: &[&str]) -> Vec<Edit> {
    let prefix = old
        .iter()
        .zip(new)
        .take_while(|(left, right)| left == right)
        .count();
    let max_suffix = old.len().min(new.len()).saturating_sub(prefix);
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(left, right)| left == right)
        .count();
    let mut edits = (0..prefix)
        .map(|index| Edit::Equal(index, index))
        .collect::<Vec<_>>();
    edits.extend((prefix..old.len() - suffix).map(Edit::Delete));
    edits.extend((prefix..new.len() - suffix).map(Edit::Insert));
    edits.extend(
        (0..suffix)
            .map(|offset| Edit::Equal(old.len() - suffix + offset, new.len() - suffix + offset)),
    );
    edits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn myers_projection_retains_line_numbers_and_internal_context() {
        let DiffRenderPolicy::Inline(rows) =
            render_policy(Some("a\nb\nc\nd\n"), Some("a\nB\nc\ne\nd\n"), false, false)
        else {
            panic!("expected inline diff");
        };
        assert_eq!(
            rows.iter().map(|row| row.kind).collect::<Vec<_>>(),
            [
                DiffLineKind::Context,
                DiffLineKind::Deletion,
                DiffLineKind::Addition,
                DiffLineKind::Context,
                DiffLineKind::Addition,
                DiffLineKind::Context,
            ]
        );
        assert_eq!(rows[1].old_line, Some(2));
        assert_eq!(rows[2].new_line, Some(2));
        assert_eq!(rows[4].new_line, Some(4));
        assert_eq!(rows[5].old_line, Some(4));
        assert_eq!(rows[5].new_line, Some(5));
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
        let huge = "x".repeat(MAX_INLINE_BYTES);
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

pub type DiffPair = (Option<DiffLine>, Option<DiffLine>);

pub fn pair_diff_rows(lines: &[DiffLine]) -> Vec<DiffPair> {
    let mut rows = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].kind == DiffLineKind::Context {
            rows.push((Some(lines[index].clone()), Some(lines[index].clone())));
            index += 1;
        } else {
            let start = index;
            while index < lines.len() && lines[index].kind != DiffLineKind::Context {
                index += 1;
            }
            let old = lines[start..index]
                .iter()
                .filter(|line| line.kind == DiffLineKind::Deletion)
                .collect::<Vec<_>>();
            let new = lines[start..index]
                .iter()
                .filter(|line| line.kind == DiffLineKind::Addition)
                .collect::<Vec<_>>();
            for i in 0..old.len().max(new.len()) {
                rows.push((
                    old.get(i).map(|line| (*line).clone()),
                    new.get(i).map(|line| (*line).clone()),
                ));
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
