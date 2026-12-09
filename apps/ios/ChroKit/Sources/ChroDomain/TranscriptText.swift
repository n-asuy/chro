/// Joining dictated words with the text around them (the desktop's
/// transcript-text.ts and the caret insertion of prompt-editor-store.ts).
public enum TranscriptText {
    /// The space to put between text and what follows it, if any. Scripts
    /// written without spaces between words (kana, Han, Thai) and their
    /// full-width punctuation get none.
    public static func spaceBetween(_ before: String, _ after: String) -> String {
        guard let last = before.unicodeScalars.last, let first = after.unicodeScalars.first else { return "" }
        if last.properties.isWhitespace || first.properties.isWhitespace { return "" }
        if opening.contains(last) || closing.contains(first) { return "" }
        return isUnspaced(last) || isUnspaced(first) ? "" : " "
    }

    /// The pieces of a recording as one text.
    public static func join(_ pieces: [String]) -> String {
        pieces.reduce(into: "") { text, piece in
            let piece = piece.trimmingWhitespace
            guard !piece.isEmpty else { return }
            text += spaceBetween(text, piece) + piece
        }
    }

    /// `words` put in place of `selection` (character offsets into `draft`;
    /// nil appends), spaced from what is on each side. The caret goes after
    /// the words, before a space added after them.
    public static func insert(_ words: String, into draft: String, replacing selection: Range<Int>?) -> (text: String, caret: Int) {
        let count = draft.count
        let lower = min(max(selection?.lowerBound ?? count, 0), count)
        let upper = min(max(selection?.upperBound ?? count, lower), count)
        let start = draft.index(draft.startIndex, offsetBy: lower)
        let end = draft.index(start, offsetBy: upper - lower)
        let before = String(draft[..<start]), after = String(draft[end...])
        let lead = spaceBetween(before, words)
        let trail = spaceBetween(words, after)
        let text = before + lead + words + trail + after
        return (text, lower + lead.count + words.count)
    }

    private static let opening = Set("([{\"'“‘「『（".unicodeScalars)
    private static let closing = Set(".,!?;:)]}”’".unicodeScalars)

    private static func isUnspaced(_ scalar: Unicode.Scalar) -> Bool {
        switch scalar.value {
        case 0x0E00...0x0E7F, // Thai
             0x3000...0x30FF, // CJK punctuation, kana
             0x3400...0x4DBF, 0x4E00...0x9FFF, 0xF900...0xFAFF, // Han
             0xFF00...0xFFEF: // full-width forms
            return true
        default:
            return false
        }
    }
}

private extension String {
    var trimmingWhitespace: String {
        let scalars = unicodeScalars
        guard let first = scalars.firstIndex(where: { !$0.properties.isWhitespace }),
              let last = scalars.lastIndex(where: { !$0.properties.isWhitespace }) else { return "" }
        return String(scalars[first...last])
    }
}
