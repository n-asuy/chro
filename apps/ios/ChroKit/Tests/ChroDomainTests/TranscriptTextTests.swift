import ChroDomain
import Testing

/// transcript-text.ts, and the caret insertion of prompt-editor-store.ts.
@Suite struct TranscriptTextTests {
    @Test func separatesWordsInScriptsThatUseSpaces() {
        #expect(TranscriptText.spaceBetween("Fix it.", "Then test") == " ")
        #expect(TranscriptText.spaceBetween("한국어", "문장") == " ")
    }

    @Test func addsNoneInScriptsThatDoNotNorWhereOneIsAlready() {
        #expect(TranscriptText.spaceBetween("です。", "次は") == "")
        #expect(TranscriptText.spaceBetween("これは", "API") == "")
        #expect(TranscriptText.spaceBetween("Fix ", "it") == "")
        #expect(TranscriptText.spaceBetween("line\n", "next") == "")
        #expect(TranscriptText.spaceBetween("", "start") == "")
        #expect(TranscriptText.spaceBetween("end", "") == "")
    }

    @Test func addsNoneInsideBracketsOrBeforeClosingPunctuation() {
        #expect(TranscriptText.spaceBetween("(", "see") == "")
        #expect(TranscriptText.spaceBetween("「", "see") == "")
        #expect(TranscriptText.spaceBetween("word", ", then") == "")
        #expect(TranscriptText.spaceBetween("word", ")") == "")
    }

    @Test func joinsARecordingsPiecesInOrder() {
        #expect(TranscriptText.join(["今日は晴れです。", "明日は雨です。"]) == "今日は晴れです。明日は雨です。")
        #expect(TranscriptText.join(["First part.", "Second part."]) == "First part. Second part.")
        #expect(TranscriptText.join([]) == "")
    }

    @Test func dropsPiecesWithNothingInThem() {
        #expect(TranscriptText.join(["First.", "  ", "", "Second."]) == "First. Second.")
    }

    @Test func insertsAtTheCaretWithSpacesOnBothSides() {
        let inserted = TranscriptText.insert("dark mode", into: "Add  to settings", replacing: 4..<4)
        #expect(inserted.text == "Add dark mode to settings")
        #expect(inserted.caret == 13)

        let between = TranscriptText.insert("dark mode", into: "Add to settings", replacing: 3..<3)
        #expect(between.text == "Add dark mode to settings")
        #expect(between.caret == 13, "the caret goes after the words, before the space added after them")
    }

    @Test func replacesTheSelection() {
        let inserted = TranscriptText.insert("blue", into: "Make it red now", replacing: 8..<11)
        #expect(inserted.text == "Make it blue now")
        #expect(inserted.caret == 12)
    }

    @Test func appendsWithoutACaret() {
        let inserted = TranscriptText.insert("Then test it.", into: "Fix the build.", replacing: nil)
        #expect(inserted.text == "Fix the build. Then test it.")
        #expect(inserted.caret == inserted.text.count)
        #expect(TranscriptText.insert("最初", into: "", replacing: nil).text == "最初")
    }

    @Test func joinsJapaneseWithoutSpaces() {
        let inserted = TranscriptText.insert("切り替えを追加", into: "設定に。", replacing: 3..<3)
        #expect(inserted.text == "設定に切り替えを追加。")
    }

    @Test func clampsACaretFromAnOlderDraft() {
        let inserted = TranscriptText.insert("more", into: "short", replacing: 20..<30)
        #expect(inserted.text == "short more")
        #expect(inserted.caret == 10)
    }

    @Test func countsCharactersNotScalars() {
        let inserted = TranscriptText.insert("ok", into: "👍🏽 done", replacing: 1..<1)
        #expect(inserted.text == "👍🏽 ok done")
    }
}
