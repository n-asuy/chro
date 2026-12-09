//! Joining dictated words with the text around them (the desktop's
//! transcript-text.ts and the caret insertion of prompt-editor-store.ts).
//!
//! Offsets are counted in characters (grapheme clusters), as the SwiftUI app
//! counts them, so a caret read from a text field lands where it was.

/// The space to put between text and what follows it, if any. Scripts
/// written without spaces between words (kana, Han, Thai) and their
/// full-width punctuation get none.
pub fn space_between(before: &str, after: &str) -> &'static str {
    let (Some(last), Some(first)) = (before.chars().last(), after.chars().next()) else {
        return "";
    };
    if last.is_whitespace() || first.is_whitespace() {
        return "";
    }
    if OPENING.contains(last) || CLOSING.contains(first) {
        return "";
    }
    if is_unspaced(last) || is_unspaced(first) {
        ""
    } else {
        " "
    }
}

/// The pieces of a recording as one text.
pub fn join<S: AsRef<str>>(pieces: &[S]) -> String {
    pieces.iter().fold(String::new(), |mut text, piece| {
        let piece = piece.as_ref().trim();
        if !piece.is_empty() {
            text.push_str(space_between(&text, piece));
            text.push_str(piece);
        }
        text
    })
}

/// The draft after an insertion, and where the caret goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inserted {
    pub text: String,
    /// Characters before the caret.
    pub caret: usize,
}

/// `words` put in place of `selection` (character offsets into `draft`;
/// `None` appends), spaced from what is on each side. The caret goes after
/// the words, before a space added after them.
pub fn insert(words: &str, draft: &str, selection: Option<std::ops::Range<usize>>) -> Inserted {
    let characters = graphemes(draft);
    let count = characters.len();
    let lower = selection.as_ref().map_or(count, |s| s.start).min(count);
    let upper = selection.map_or(count, |s| s.end).clamp(lower, count);
    let before: String = characters[..lower].concat();
    let after: String = characters[upper..].concat();
    let lead = space_between(&before, words);
    let trail = space_between(words, &after);
    Inserted {
        text: format!("{before}{lead}{words}{trail}{after}"),
        caret: lower + lead.len() + graphemes(words).len(),
    }
}

/// The text's characters as a person counts them: a base and what joins it
/// (combining marks, variation selectors, emoji modifiers and zero-width
/// joins).
fn graphemes(text: &str) -> Vec<&str> {
    let mut characters: Vec<&str> = Vec::new();
    let mut start = 0;
    let mut joined = false;
    for (index, scalar) in text.char_indices() {
        let extends = joined || index == 0 || is_extending(scalar);
        joined = scalar == '\u{200D}';
        if !extends {
            characters.push(&text[start..index]);
            start = index;
        }
    }
    if !text.is_empty() {
        characters.push(&text[start..]);
    }
    characters
}

fn is_extending(scalar: char) -> bool {
    matches!(scalar as u32,
        0x0300..=0x036F      // combining diacritical marks
        | 0x1AB0..=0x1AFF
        | 0x1DC0..=0x1DFF
        | 0x20D0..=0x20FF
        | 0x3099..=0x309A    // kana voicing marks
        | 0xFE00..=0xFE0F    // variation selectors
        | 0xFE20..=0xFE2F
        | 0x1F3FB..=0x1F3FF  // emoji skin tones
        | 0xE0020..=0xE007F  // tag characters
        | 0x200D)
}

const OPENING: &str = "([{\"'“‘「『（";
const CLOSING: &str = ".,!?;:)]}”’";

fn is_unspaced(scalar: char) -> bool {
    matches!(scalar as u32,
        0x0E00..=0x0E7F                                  // Thai
        | 0x3000..=0x30FF                                // CJK punctuation, kana
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF // Han
        | 0xFF00..=0xFFEF) // full-width forms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_words_in_scripts_that_use_spaces() {
        assert_eq!(space_between("Fix it.", "Then test"), " ");
        assert_eq!(space_between("한국어", "문장"), " ");
    }

    #[test]
    fn adds_none_in_scripts_that_do_not_nor_where_one_is_already() {
        assert_eq!(space_between("です。", "次は"), "");
        assert_eq!(space_between("これは", "API"), "");
        assert_eq!(space_between("Fix ", "it"), "");
        assert_eq!(space_between("line\n", "next"), "");
        assert_eq!(space_between("", "start"), "");
        assert_eq!(space_between("end", ""), "");
    }

    #[test]
    fn adds_none_inside_brackets_or_before_closing_punctuation() {
        assert_eq!(space_between("(", "see"), "");
        assert_eq!(space_between("「", "see"), "");
        assert_eq!(space_between("word", ", then"), "");
        assert_eq!(space_between("word", ")"), "");
    }

    #[test]
    fn joins_a_recordings_pieces_in_order() {
        assert_eq!(
            join(&["今日は晴れです。", "明日は雨です。"]),
            "今日は晴れです。明日は雨です。"
        );
        assert_eq!(
            join(&["First part.", "Second part."]),
            "First part. Second part."
        );
        assert_eq!(join::<&str>(&[]), "");
    }

    #[test]
    fn drops_pieces_with_nothing_in_them() {
        assert_eq!(join(&["First.", "  ", "", "Second."]), "First. Second.");
    }

    #[test]
    fn inserts_at_the_caret_with_spaces_on_both_sides() {
        let inserted = insert("dark mode", "Add  to settings", Some(4..4));
        assert_eq!(inserted.text, "Add dark mode to settings");
        assert_eq!(inserted.caret, 13);
        let between = insert("dark mode", "Add to settings", Some(3..3));
        assert_eq!(between.text, "Add dark mode to settings");
        // The caret goes after the words, before the space added after them.
        assert_eq!(between.caret, 13);
    }

    #[test]
    fn replaces_the_selection() {
        let inserted = insert("blue", "Make it red now", Some(8..11));
        assert_eq!(inserted.text, "Make it blue now");
        assert_eq!(inserted.caret, 12);
    }

    #[test]
    fn appends_without_a_caret() {
        let inserted = insert("Then test it.", "Fix the build.", None);
        assert_eq!(inserted.text, "Fix the build. Then test it.");
        assert_eq!(inserted.caret, inserted.text.chars().count());
        assert_eq!(insert("最初", "", None).text, "最初");
    }

    #[test]
    fn joins_japanese_without_spaces() {
        let inserted = insert("切り替えを追加", "設定に。", Some(3..3));
        assert_eq!(inserted.text, "設定に切り替えを追加。");
    }

    #[test]
    fn clamps_a_caret_from_an_older_draft() {
        let inserted = insert("more", "short", Some(20..30));
        assert_eq!(inserted.text, "short more");
        assert_eq!(inserted.caret, 10);
    }

    #[test]
    fn counts_characters_not_scalars() {
        let inserted = insert("ok", "👍🏽 done", Some(1..1));
        assert_eq!(inserted.text, "👍🏽 ok done");
    }
}
