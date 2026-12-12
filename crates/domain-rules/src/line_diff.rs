//! Line diffs of whole old and new contents (the server sends contents, not
//! patches), and what an open file's change markers compare against.
//!
//! Lines are compared as git compares them: each with its terminator, so a
//! line-ending change (`\r\n` to `\n`) and a missing final newline are
//! changes. A row's text leaves the terminator out.
//!
//! The diff is Myers' algorithm in linear space (divide and conquer on the
//! middle snake), after stripping the common prefix and suffix of each
//! region. Its work is bounded by a fixed budget rather than a clock, so the
//! same contents always give the same rows on every client: once the budget
//! is spent, each region still open becomes its deletions followed by its
//! additions. Within a change, deletions always come before the additions
//! that replace them.

/// Old plus new contents past this many bytes are not diffed. It is the
/// same cap the server applies before it sends contents inline.
pub const MAX_DIFF_BYTES: usize = 512 * 1024;

/// Diagonals visited plus lines matched along snakes, across one diff.
pub const WORK_BUDGET: usize = 50_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLineKind {
    Context,
    Addition,
    Deletion,
}

/// One row of a diff; line numbers are 1-based.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<usize>,
    pub new_line: Option<usize>,
    pub text: String,
}

/// A line's text without its terminator.
fn line_text(line: &str) -> String {
    let line = line.strip_suffix('\n').unwrap_or(line);
    line.strip_suffix('\r').unwrap_or(line).to_owned()
}

/// Every line of both sides in order, or `None` past [`MAX_DIFF_BYTES`].
pub fn diff_lines(old: &str, new: &str) -> Option<Vec<DiffLine>> {
    diff_lines_within(old, new, WORK_BUDGET)
}

/// [`diff_lines`] with its own work budget.
pub fn diff_lines_within(old: &str, new: &str, budget: usize) -> Option<Vec<DiffLine>> {
    if old.len().saturating_add(new.len()) > MAX_DIFF_BYTES {
        return None;
    }
    let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let mut diff = Myers {
        old: &old_lines,
        new: &new_lines,
        work: 0,
        budget,
        edits: Vec::with_capacity(old_lines.len().max(new_lines.len())),
    };
    diff.conquer(0..old_lines.len(), 0..new_lines.len());
    let mut rows = Vec::with_capacity(diff.edits.len());
    let mut edits = diff.edits.into_iter().peekable();
    while let Some(edit) = edits.next() {
        let Edit::Equal(old, new) = edit else {
            // A change: every deletion of the run, then every addition.
            let mut run = vec![edit];
            while let Some(next) = edits.next_if(|edit| !matches!(edit, Edit::Equal(..))) {
                run.push(next);
            }
            rows.extend(run.iter().filter_map(|edit| match *edit {
                Edit::Delete(old) => Some(DiffLine {
                    kind: DiffLineKind::Deletion,
                    old_line: Some(old + 1),
                    new_line: None,
                    text: line_text(old_lines[old]),
                }),
                _ => None,
            }));
            rows.extend(run.iter().filter_map(|edit| match *edit {
                Edit::Insert(new) => Some(DiffLine {
                    kind: DiffLineKind::Addition,
                    old_line: None,
                    new_line: Some(new + 1),
                    text: line_text(new_lines[new]),
                }),
                _ => None,
            }));
            continue;
        };
        rows.push(DiffLine {
            kind: DiffLineKind::Context,
            old_line: Some(old + 1),
            new_line: Some(new + 1),
            text: line_text(new_lines[new]),
        });
    }
    Some(rows)
}

#[derive(Clone, Copy, Debug)]
enum Edit {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

struct Myers<'a> {
    old: &'a [&'a str],
    new: &'a [&'a str],
    work: usize,
    budget: usize,
    edits: Vec<Edit>,
}

impl Myers<'_> {
    fn conquer(&mut self, mut old: std::ops::Range<usize>, mut new: std::ops::Range<usize>) {
        while old.start < old.end
            && new.start < new.end
            && self.old[old.start] == self.new[new.start]
        {
            self.edits.push(Edit::Equal(old.start, new.start));
            old.start += 1;
            new.start += 1;
        }
        let mut suffix = 0;
        while old.start < old.end - suffix
            && new.start < new.end - suffix
            && self.old[old.end - suffix - 1] == self.new[new.end - suffix - 1]
        {
            suffix += 1;
        }
        old.end -= suffix;
        new.end -= suffix;

        if old.is_empty() || new.is_empty() {
            self.edits.extend(old.clone().map(Edit::Delete));
            self.edits.extend(new.clone().map(Edit::Insert));
        } else if let Some((x, y)) = self.middle_snake(old.clone(), new.clone()) {
            self.conquer(old.start..x, new.start..y);
            self.conquer(x..old.end, y..new.end);
        } else {
            self.edits.extend(old.clone().map(Edit::Delete));
            self.edits.extend(new.clone().map(Edit::Insert));
        }

        self.edits
            .extend((0..suffix).map(|offset| Edit::Equal(old.end + offset, new.end + offset)));
    }

    /// The start of the middle snake of an optimal path through the region,
    /// or `None` once the budget is spent.
    fn middle_snake(
        &mut self,
        old: std::ops::Range<usize>,
        new: std::ops::Range<usize>,
    ) -> Option<(usize, usize)> {
        let n = old.len() as isize;
        let m = new.len() as isize;
        let delta = n - m;
        let odd = delta & 1 == 1;
        let d_max = (n + m + 1) / 2 + 1;
        // Furthest x per diagonal k, forward from the top left and backward
        // from the bottom right (x counted from the end), offset by d_max.
        let mut forward = vec![0isize; 2 * d_max as usize + 1];
        let mut backward = vec![0isize; 2 * d_max as usize + 1];
        let at = |k: isize| (k + d_max) as usize;
        for d in 0..d_max {
            if self.work > self.budget {
                return None;
            }
            let mut k = d;
            while k >= -d {
                self.work += 1;
                let mut x = if k == -d || (k != d && forward[at(k - 1)] < forward[at(k + 1)]) {
                    forward[at(k + 1)]
                } else {
                    forward[at(k - 1)] + 1
                };
                let y = x - k;
                let (x0, y0) = (x, y);
                let mut y = y;
                while x < n
                    && y < m
                    && self.old[old.start + x as usize] == self.new[new.start + y as usize]
                {
                    x += 1;
                    y += 1;
                    self.work += 1;
                }
                forward[at(k)] = x;
                if odd && (k - delta).abs() < d && forward[at(k)] + backward[at(-(k - delta))] >= n
                {
                    return Some((old.start + x0 as usize, new.start + y0 as usize));
                }
                k -= 2;
            }
            let mut k = d;
            while k >= -d {
                self.work += 1;
                let mut x = if k == -d || (k != d && backward[at(k - 1)] < backward[at(k + 1)]) {
                    backward[at(k + 1)]
                } else {
                    backward[at(k - 1)] + 1
                };
                let mut y = x - k;
                while x < n
                    && y < m
                    && self.old[old.end - 1 - x as usize] == self.new[new.end - 1 - y as usize]
                {
                    x += 1;
                    y += 1;
                    self.work += 1;
                }
                backward[at(k)] = x;
                if !odd
                    && (k - delta).abs() <= d
                    && backward[at(k)] + forward[at(-(k - delta))] >= n
                {
                    return Some((old.end - x as usize, new.end - y as usize));
                }
                k -= 2;
            }
        }
        None
    }
}

/// Rows of the split view: each deletion beside the addition that replaced
/// it, context on both sides.
pub type DiffPair = (Option<DiffLine>, Option<DiffLine>);

pub fn pair_diff_rows(lines: &[DiffLine]) -> Vec<DiffPair> {
    let mut rows = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        if lines[index].kind == DiffLineKind::Context {
            rows.push((Some(lines[index].clone()), Some(lines[index].clone())));
            index += 1;
            continue;
        }
        let start = index;
        while index < lines.len() && lines[index].kind != DiffLineKind::Context {
            index += 1;
        }
        let side = |kind| {
            lines[start..index]
                .iter()
                .filter(move |line| line.kind == kind)
                .cloned()
        };
        let (mut old, mut new) = (side(DiffLineKind::Deletion), side(DiffLineKind::Addition));
        loop {
            match (old.next(), new.next()) {
                (None, None) => break,
                pair => rows.push(pair),
            }
        }
    }
    rows
}

/// A file in the scope's diff, as the change markers see it.
#[derive(Clone, Copy, Debug)]
pub struct ChangedFile<'a> {
    pub path: &'a str,
    /// The text before the change (empty for a new file); `None` when the
    /// diff has no comparable text (binary, omitted).
    pub old_text: Option<&'a str>,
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

impl ChangeBase {
    pub fn resolve<'a>(
        path: &str,
        changes: impl IntoIterator<Item = ChangedFile<'a>>,
        loading: bool,
    ) -> Self {
        let target = path.trim_start_matches('/');
        match changes
            .into_iter()
            .find(|change| change.path.trim_start_matches('/') == target)
        {
            None if loading => Self::Unknown,
            None => Self::Unchanged,
            Some(ChangedFile {
                old_text: Some(text),
                ..
            }) => Self::Changed(text.to_owned()),
            Some(_) => Self::Unavailable,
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

#[cfg(test)]
mod tests {
    use super::*;
    use DiffLineKind::{Addition, Context, Deletion};

    fn kinds(rows: &[DiffLine]) -> Vec<DiffLineKind> {
        rows.iter().map(|row| row.kind).collect()
    }

    #[test]
    fn a_change_shows_its_deletions_before_its_additions_with_line_numbers() {
        let rows = diff_lines("a\nb\nc\nd\n", "a\nB\nc\ne\nd\n").unwrap();
        assert_eq!(
            kinds(&rows),
            [Context, Deletion, Addition, Context, Addition, Context]
        );
        assert_eq!(rows[1].old_line, Some(2));
        assert_eq!(rows[2].new_line, Some(2));
        assert_eq!(rows[4].new_line, Some(4));
        assert_eq!((rows[5].old_line, rows[5].new_line), (Some(4), Some(5)));
    }

    #[test]
    fn interleaved_edits_of_one_change_are_grouped() {
        let rows = diff_lines("x\ny\nz\n", "p\nq\n").unwrap();
        assert_eq!(
            kinds(&rows),
            [Deletion, Deletion, Deletion, Addition, Addition]
        );
    }

    #[test]
    fn the_diff_is_minimal() {
        let rows = diff_lines("a\nb\nc\na\nb\nb\na\n", "c\nb\na\nb\na\nc\n").unwrap();
        let changes = rows.iter().filter(|row| row.kind != Context).count();
        assert_eq!(changes, 5);
    }

    #[test]
    fn line_endings_and_a_missing_final_newline_are_changes() {
        let rows = diff_lines("a\r\nb\r\n", "a\nb\n").unwrap();
        assert_eq!(kinds(&rows), [Deletion, Deletion, Addition, Addition]);
        assert_eq!(rows[0].text, "a", "the row text leaves the terminator out");
        let rows = diff_lines("a\nb", "a\nb\n").unwrap();
        assert_eq!(kinds(&rows), [Context, Deletion, Addition]);
        assert_eq!((rows[1].text.as_str(), rows[2].text.as_str()), ("b", "b"));
        assert_eq!(kinds(&diff_lines("", "a\n").unwrap()), [Addition]);
        assert!(diff_lines("", "").unwrap().is_empty());
    }

    #[test]
    fn nothing_is_diffed_past_the_size_cap() {
        let huge = "x\n".repeat(MAX_DIFF_BYTES / 2 + 1);
        assert_eq!(diff_lines(&huge, "changed\n"), None);
    }

    #[test]
    fn two_unrelated_files_under_the_cap_finish_within_the_budget() {
        let unrelated = |tag: char| {
            (0..30_000)
                .map(|n| format!("{tag}{n}\n"))
                .collect::<String>()
        };
        let (old, new) = (unrelated('a'), unrelated('b'));
        assert!(old.len() + new.len() <= MAX_DIFF_BYTES);
        let rows = diff_lines(&old, &new).unwrap();
        assert_eq!(
            rows.iter().filter(|row| row.kind == Deletion).count(),
            30_000
        );
        assert_eq!(
            rows.iter().filter(|row| row.kind == Addition).count(),
            30_000
        );
    }

    #[test]
    fn a_spent_budget_keeps_the_common_ends_and_replaces_the_middle() {
        let rows = diff_lines_within("a\nb\nc\nd\ne\n", "a\nc\nb\nd\ne\n", 0).unwrap();
        assert_eq!(
            kinds(&rows),
            [Context, Deletion, Deletion, Addition, Addition, Context, Context]
        );
    }

    #[test]
    fn split_rows_pair_replacements() {
        let rows = diff_lines("a\nb\nc\n", "a\nB\nB2\nc\n").unwrap();
        let shape: Vec<(Option<String>, Option<String>)> = pair_diff_rows(&rows)
            .into_iter()
            .map(|(old, new)| (old.map(|line| line.text), new.map(|line| line.text)))
            .collect();
        let text = |value: &str| Some(value.to_owned());
        assert_eq!(
            shape,
            [
                (text("a"), text("a")),
                (text("b"), text("B")),
                (None, text("B2")),
                (text("c"), text("c")),
            ]
        );
    }

    #[test]
    fn the_change_base_follows_the_scopes_diff() {
        let changes = [
            ChangedFile {
                path: "/docs/a.md",
                old_text: Some("old"),
            },
            ChangedFile {
                path: "new.md",
                old_text: Some(""),
            },
            ChangedFile {
                path: "image.png",
                old_text: None,
            },
        ];
        let base = |path, loading| ChangeBase::resolve(path, changes, loading);
        assert_eq!(base("docs/a.md", false), ChangeBase::Changed("old".into()));
        assert_eq!(base("/docs/a.md", true), ChangeBase::Changed("old".into()));
        assert_eq!(base("new.md", false), ChangeBase::Changed(String::new()));
        assert_eq!(base("image.png", false), ChangeBase::Unavailable);
        assert_eq!(base("other.md", true), ChangeBase::Unknown);
        assert_eq!(base("other.md", false), ChangeBase::Unchanged);
        assert_eq!(ChangeBase::Unchanged.text(Some("disk")), Some("disk"));
        assert_eq!(
            ChangeBase::Changed("old".into()).text(Some("disk")),
            Some("old")
        );
        assert_eq!(ChangeBase::Unknown.text(Some("disk")), None);
        assert_eq!(ChangeBase::Unavailable.text(Some("disk")), None);
    }
}
