//! Three-way merge of an unsaved edit onto a version changed on disk.

use std::time::{Duration, Instant};

use similar::{Algorithm, DiffOp, TextDiff};

/// Bounds the character diff of two very different documents.
const MERGE_DIFF_DEADLINE: Duration = Duration::from_secs(1);

/// One stretch of the alignment between `base` and another version, in
/// character offsets. `equal` stretches map offset for offset; the others were
/// rewritten (inserted, deleted or replaced) by that version.
struct Segment {
    old: (usize, usize),
    new: (usize, usize),
    equal: bool,
}

fn char_ops(old: &str, new: &str) -> Vec<DiffOp> {
    TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .deadline(Instant::now() + MERGE_DIFF_DEADLINE)
        .diff_chars(old, new)
        .ops()
        .to_vec()
}

fn segments(ops: &[DiffOp]) -> Vec<Segment> {
    let segments = ops
        .iter()
        .map(|op| {
            let (_, old, new) = op.as_tag_tuple();
            Segment {
                old: (old.start, old.end),
                new: (new.start, new.end),
                equal: matches!(op, DiffOp::Equal { .. }),
            }
        })
        .collect();
    cleanup_semantic(segments)
}

impl Segment {
    fn edit_len(&self) -> usize {
        (self.old.1 - self.old.0).max(self.new.1 - self.new.0)
    }
}

/// Folds an unchanged run into the edits around it when it is no longer than
/// either of them. A character diff of `shared` → `mine` otherwise splits on
/// the shared `e`; folded, it reads as the one-word replacement a person made.
fn cleanup_semantic(mut segments: Vec<Segment>) -> Vec<Segment> {
    let mut index = 1;
    while index + 1 < segments.len() {
        let (before, equal, after) = (&segments[index - 1], &segments[index], &segments[index + 1]);
        let short = equal.edit_len();
        if equal.equal
            && !before.equal
            && !after.equal
            && short <= before.edit_len()
            && short <= after.edit_len()
        {
            let folded = Segment {
                old: (before.old.0, after.old.1),
                new: (before.new.0, after.new.1),
                equal: false,
            };
            segments.splice(index - 1..=index + 1, [folded]);
            index = index.saturating_sub(1).max(1);
        } else {
            index += 1;
        }
    }
    segments
}

/// Where a change starting at base offset `at` begins in the other version.
/// Text the other version inserted exactly at `at` stays before it.
fn map_start(segments: &[Segment], at: usize, other_len: usize) -> usize {
    segments
        .iter()
        .find(|segment| segment.old.0 <= at && at < segment.old.1)
        .map_or(other_len, |segment| {
            if segment.equal {
                segment.new.0 + (at - segment.old.0)
            } else {
                segment.new.0
            }
        })
}

/// Where a change ending at base offset `at` ends in the other version. Text
/// the other version inserted exactly at `at` stays after it.
fn map_end(segments: &[Segment], at: usize) -> usize {
    segments
        .iter()
        .find(|segment| segment.old.0 < at && at <= segment.old.1)
        .map_or(0, |segment| {
            if segment.equal {
                segment.new.0 + (at - segment.old.0)
            } else {
                segment.new.1
            }
        })
}

/// Replays the local edit (`base` → `mine`) onto the external version
/// (`base` → `theirs`). Every local change lands at the place its surrounding
/// text moved to, so edits on either side of the document both survive. Where
/// both sides rewrote the same text, the local edit wins: it is what the user
/// is looking at and has not saved yet.
pub fn merge_text_changes(base: &str, mine: &str, theirs: &str) -> String {
    let mine_chars = mine.chars().collect::<Vec<_>>();
    let theirs_chars = theirs.chars().collect::<Vec<_>>();
    let external = segments(&char_ops(base, theirs));
    let mut merged = String::with_capacity(theirs.len().max(mine.len()));
    let mut cursor = 0;
    for edit in segments(&char_ops(base, mine)) {
        if edit.equal {
            continue;
        }
        let start = map_start(&external, edit.old.0, theirs_chars.len()).max(cursor);
        let end = if edit.old.0 == edit.old.1 {
            start
        } else {
            map_end(&external, edit.old.1).max(start)
        };
        merged.extend(&theirs_chars[cursor..start]);
        merged.extend(&mine_chars[edit.new.0..edit.new.1]);
        cursor = end;
    }
    merged.extend(&theirs_chars[cursor..]);
    merged
}

#[cfg(test)]
mod tests {
    use super::merge_text_changes;

    #[test]
    fn keeps_a_local_append_and_an_external_prepend() {
        assert_eq!(
            merge_text_changes(
                "alpha\nbeta\ngamma\n",
                "alpha\nbeta\ngamma\nmine\n",
                "theirs\nalpha\nbeta\ngamma\n",
            ),
            "theirs\nalpha\nbeta\ngamma\nmine\n"
        );
    }

    #[test]
    fn lands_a_local_edit_where_its_line_moved_to() {
        assert_eq!(
            merge_text_changes(
                "TOP\nbase line\n",
                "TOP\nbase line MINE\n",
                "TOP\nX\nbase line\n"
            ),
            "TOP\nX\nbase line MINE\n"
        );
        assert_eq!(
            merge_text_changes("base line\n", "base line MINE\n", "TOP\nbase line\n"),
            "TOP\nbase line MINE\n"
        );
    }

    #[test]
    fn replays_deletions_and_replacements() {
        assert_eq!(
            merge_text_changes("one two three\n", "one three\n", "one two three\nfour\n"),
            "one three\nfour\n"
        );
        assert_eq!(
            merge_text_changes("a\nb\nc\n", "a\nB\nc\n", "z\na\nb\nc\n"),
            "z\na\nB\nc\n"
        );
    }

    #[test]
    fn prefers_the_local_edit_where_both_sides_rewrote_the_same_text() {
        assert_eq!(
            merge_text_changes(
                "keep\nshared\nkeep\n",
                "keep\nmine\nkeep\n",
                "keep\ntheirs\nkeep\n"
            ),
            "keep\nmine\nkeep\n"
        );
    }

    #[test]
    fn handles_multibyte_text() {
        assert_eq!(
            merge_text_changes("日本語\n", "日本語です\n", "前文\n日本語\n"),
            "前文\n日本語です\n"
        );
    }

    #[test]
    fn returns_the_external_version_when_nothing_was_edited_locally() {
        assert_eq!(merge_text_changes("a", "a", "b"), "b");
        assert_eq!(merge_text_changes("", "", "new"), "new");
        assert_eq!(merge_text_changes("", "mine", "theirs"), "theirsmine");
    }
}
