//! Joining speech pieces and inserting them at a Unicode-safe caret.
//! Shared by the composer and dictation surfaces.
use std::ops::Range;

pub fn space_between(before: &str, after: &str) -> &'static str {
    let (Some(last), Some(first)) = (before.chars().next_back(), after.chars().next()) else {
        return "";
    };
    let unspaced = |c: char| matches!(c, '\u{0e00}'..='\u{0e7f}' | '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}' | '\u{ff00}'..='\u{ffef}');
    if last.is_whitespace()
        || first.is_whitespace()
        || "([{\"'“‘「『（".contains(last)
        || ".,!?;:)]}”’".contains(first)
        || unspaced(last)
        || unspaced(first)
    {
        ""
    } else {
        " "
    }
}

pub fn join_pieces(pieces: &[String]) -> String {
    pieces.iter().fold(String::new(), |mut text, piece| {
        text.push_str(space_between(&text, piece));
        text.push_str(piece);
        text
    })
}

/// Invalid offsets fall back to append, without slicing through a character.
pub fn insert(text: &str, selection: Range<usize>, words: &str) -> (String, usize) {
    if words.is_empty() {
        return (text.to_owned(), selection.end.min(text.len()));
    }
    let selection = if selection.start <= selection.end
        && text.is_char_boundary(selection.start)
        && text.is_char_boundary(selection.end)
    {
        selection
    } else {
        text.len()..text.len()
    };
    let (before, after) = (&text[..selection.start], &text[selection.end..]);
    let left = space_between(before, words);
    let right = space_between(words, after);
    let caret = before.len() + left.len() + words.len();
    (format!("{before}{left}{words}{right}{after}"), caret)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn words_are_spaced_but_unspaced_scripts_and_punctuation_are_not() {
        for (a, b, want) in [
            ("Fix it.", "Then test", " "),
            ("한국어", "문장", " "),
            ("です。", "次は", ""),
            ("これは", "API", ""),
            ("Fix ", "it", ""),
            ("line\n", "next", ""),
            ("", "start", ""),
            ("(", "see", ""),
            ("word", ", then", ""),
        ] {
            assert_eq!(space_between(a, b), want);
        }
        assert_eq!(
            join_pieces(&["First part.".into(), "Second part.".into()]),
            "First part. Second part."
        );
        assert_eq!(
            join_pieces(&["今日は晴れです。".into(), "明日は雨です。".into()]),
            "今日は晴れです。明日は雨です。"
        );
    }
    #[test]
    fn insertion_follows_the_caret_and_can_repeat() {
        let (text, caret) = insert("Please test", 6..6, "fix and");
        assert_eq!(text, "Please fix and test");
        let (text, _) = insert(&text, caret..caret, "then");
        assert_eq!(text, "Please fix and then test");
        assert_eq!(
            insert("Fix it.", 7..7, "Then test.").0,
            "Fix it. Then test."
        );
        assert_eq!(insert("", 0..0, "こんにちは。").0, "こんにちは。");
    }
    #[test]
    fn selection_is_replaced_and_invalid_byte_offsets_append() {
        assert_eq!(insert("A old Z", 2..5, "new").0, "A new Z");
        assert_eq!(insert("日本語", 1..1, "です").0, "日本語です");
    }
}
