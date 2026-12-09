import ChroDomain
import SwiftUI

/// A Markdown table (components/markdown.tsx `table`): its columns share the width at hand
/// and their text wraps; it scrolls sideways only when the columns' minimums are wider.
struct MarkdownTable<Content: View>: View {
    struct Cell {
        var content: Content
        var alignment: MarkdownDocument.Alignment
        /// The width of its longest word.
        var longestWord: CGFloat
    }

    var header: [Cell]
    var rows: [[Cell]]

    @ScaledMetric(relativeTo: .body) private var minimumTextWidth: CGFloat = 60
    /// A longer word (a path, a URL) breaks inside.
    @ScaledMetric(relativeTo: .body) private var maximumWordWidth: CGFloat = 140

    private let insets = EdgeInsets(top: 10, leading: 14, bottom: 10, trailing: 14)

    var body: some View {
        // The grid's ideal width is its minimum, so the sideways scroll takes over exactly when that does not fit.
        ViewThatFits(in: .horizontal) {
            grid
            ScrollView(.horizontal, showsIndicators: false) { grid }
        }
        .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(Palette.border))
        .clipShape(RoundedRectangle(cornerRadius: 8))
    }

    private var grid: some View {
        MarkdownTableLayout(columnCount: header.count) {
            ForEach(Array(header.enumerated()), id: \.offset) { _, cell in
                cellView(cell)
                    .textCase(.uppercase)
                    .background(Palette.muted)
                    .layoutValue(key: MarkdownTableMinimumWidth.self, value: minimumWidth(cell))
            }
            ForEach(Array(rows.enumerated()), id: \.offset) { _, row in
                ForEach(Array(row.enumerated()), id: \.offset) { _, cell in
                    cellView(cell)
                        .overlay(alignment: .top) { Divider() }
                        .layoutValue(key: MarkdownTableMinimumWidth.self, value: minimumWidth(cell))
                }
            }
        }
    }

    private func cellView(_ cell: Cell) -> some View {
        cell.content
            .multilineTextAlignment(textAlignment(cell.alignment))
            .padding(insets)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: frameAlignment(cell.alignment))
    }

    private func textAlignment(_ alignment: MarkdownDocument.Alignment) -> TextAlignment {
        switch alignment {
        case .leading: .leading
        case .center: .center
        case .trailing: .trailing
        }
    }

    private func frameAlignment(_ alignment: MarkdownDocument.Alignment) -> Alignment {
        switch alignment {
        case .leading: .leading
        case .center: .center
        case .trailing: .trailing
        }
    }

    private func minimumWidth(_ cell: Cell) -> CGFloat {
        min(max(cell.longestWord.rounded(.up), minimumTextWidth), maximumWordWidth) + insets.leading + insets.trailing
    }
}

/// The width a cell would rather scroll than shrink below.
private struct MarkdownTableMinimumWidth: LayoutValueKey {
    static let defaultValue: CGFloat = 0
}

/// Lays cells out row by row, `columnCount` to a row, every cell filling its column and row.
private struct MarkdownTableLayout: Layout {
    var columnCount: Int

    struct Cache {
        var columns: [MarkdownTableColumns.Column]
        var measured: (width: CGFloat?, grid: Measurement)?
    }

    struct Measurement {
        var columns: [CGFloat]
        var rows: [CGFloat]
        var size: CGSize { CGSize(width: columns.reduce(0, +), height: rows.reduce(0, +)) }
    }

    func makeCache(subviews: Subviews) -> Cache {
        var columns = [MarkdownTableColumns.Column](repeating: .init(minimum: 0, ideal: 0), count: columnCount)
        for (index, cell) in subviews.enumerated() {
            let ideal = cell.sizeThatFits(.unspecified).width
            let column = index % columnCount
            columns[column].ideal = max(columns[column].ideal, ideal)
            columns[column].minimum = max(columns[column].minimum, min(ideal, cell[MarkdownTableMinimumWidth.self]))
        }
        return Cache(columns: columns)
    }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) -> CGSize {
        measure(width: proposal.width, subviews: subviews, cache: &cache).size
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) {
        let grid = measure(width: proposal.width, subviews: subviews, cache: &cache)
        var origin = bounds.origin
        for (row, height) in grid.rows.enumerated() {
            origin.x = bounds.minX
            for (column, width) in grid.columns.enumerated() {
                subviews[row * columnCount + column].place(at: origin, proposal: ProposedViewSize(width: width, height: height))
                origin.x += width
            }
            origin.y += height
        }
    }

    private func measure(width: CGFloat?, subviews: Subviews, cache: inout Cache) -> Measurement {
        if let measured = cache.measured, measured.width == width { return measured.grid }
        let available = width.flatMap { $0.isFinite ? Double($0) : nil }
        let columns = MarkdownTableColumns.widths(cache.columns, available: available).map { CGFloat($0) }
        let rows = stride(from: 0, to: subviews.count, by: max(1, columnCount)).map { start in
            (0..<columnCount).map { subviews[start + $0].sizeThatFits(ProposedViewSize(width: columns[$0], height: nil)).height }.max() ?? 0
        }
        let grid = Measurement(columns: columns, rows: rows)
        cache.measured = (width, grid)
        return grid
    }
}
