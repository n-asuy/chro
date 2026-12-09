/// Column widths of a Markdown table: text wraps to fit the width at hand, and the table
/// only grows past it when the columns' minimums do.
public enum MarkdownTableColumns {
    public struct Column: Equatable, Sendable {
        /// The width below which the column's text would break inside a word.
        public var minimum: Double
        /// The width that holds every cell on one line.
        public var ideal: Double

        public init(minimum: Double, ideal: Double) {
            self.minimum = minimum
            self.ideal = ideal
        }
    }

    /// Whole-point widths. Columns that fit in an equal share keep their ideal width and the
    /// others split what is left; without an available width every column takes its minimum.
    public static func widths(_ columns: [Column], available: Double?) -> [Double] {
        let minimums = columns.map { $0.minimum.rounded(.up) }
        let ideals = zip(columns, minimums).map { max($0.ideal.rounded(.up), $1) }
        guard let available = available?.rounded(.down), available > minimums.reduce(0, +) else { return minimums }
        let idealTotal = ideals.reduce(0, +)
        let exact = idealTotal <= available
            ? ideals.map { idealTotal > 0 ? $0 * available / idealTotal : available / Double(ideals.count) }
            : shared(available, minimums: minimums, ideals: ideals)
        return wholePoints(exact, total: available)
    }

    /// Every column at one common level, held between its minimum and its ideal, with the level
    /// chosen so the columns fill the available width.
    private static func shared(_ available: Double, minimums: [Double], ideals: [Double]) -> [Double] {
        func widths(at level: Double) -> [Double] { zip(minimums, ideals).map { min(max(level, $0), $1) } }
        // The total is linear between two bounds, so the level sits past the last bound that still fits.
        let floor = (minimums + ideals).filter { widths(at: $0).reduce(0, +) <= available }.max() ?? 0
        let base = widths(at: floor)
        let growing = base.indices.filter { minimums[$0] <= floor && floor < ideals[$0] }
        guard !growing.isEmpty else { return base }
        let room = (available - base.reduce(0, +)) / Double(growing.count)
        return base.indices.map { growing.contains($0) ? base[$0] + room : base[$0] }
    }

    /// Rounds down and hands the leftover points out one each, so cell backgrounds meet without seams.
    private static func wholePoints(_ widths: [Double], total: Double) -> [Double] {
        var result = widths.map { $0.rounded(.down) }
        let byFraction = widths.indices.sorted { widths[$0] - result[$0] > widths[$1] - result[$1] }
        for column in byFraction.prefix(max(0, Int(total - result.reduce(0, +)))) { result[column] += 1 }
        return result
    }

    /// The pieces of a cell a line break cannot split: words, and single characters of scripts written without spaces.
    public static func unbreakableRuns(of cell: String) -> [String] {
        var runs: [String] = []
        var word = ""
        func flush() {
            if !word.isEmpty { runs.append(word); word = "" }
        }
        for character in cell {
            if character.isWhitespace {
                flush()
            } else if breaksAnywhere(character) {
                flush()
                runs.append(String(character))
            } else {
                word.append(character)
            }
        }
        flush()
        return runs
    }

    private static func breaksAnywhere(_ character: Character) -> Bool {
        guard let scalar = character.unicodeScalars.first?.value else { return false }
        // CJK punctuation, kana, ideographs, Hangul and full-width forms.
        return (0x2E80...0xA4CF).contains(scalar) || (0xAC00...0xD7A3).contains(scalar)
            || (0xF900...0xFAFF).contains(scalar) || (0xFE30...0xFFEF).contains(scalar) || (0x20000...0x3FFFF).contains(scalar)
    }
}
