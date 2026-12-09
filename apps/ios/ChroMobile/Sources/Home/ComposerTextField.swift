import SwiftUI

/// The composer's text field. From iOS 18 it reports its caret to the model
/// and shows the caret the model moves (dictated words go in at the caret);
/// iOS 17 has no caret to read, so dictated words go at the end there.
struct ComposerTextField: View {
    @Bindable var model: ComposerModel
    let focused: FocusState<Bool>.Binding

    var body: some View {
        if #available(iOS 18, *) {
            CaretTrackingField(model: model, focused: focused)
        } else {
            TextField("", text: $model.text, axis: .vertical).composerFieldStyle(focused)
        }
    }
}

@available(iOS 18, *)
private struct CaretTrackingField: View {
    @Bindable var model: ComposerModel
    let focused: FocusState<Bool>.Binding
    @State private var selection: TextSelection?

    var body: some View {
        TextField("", text: $model.text, selection: $selection, axis: .vertical)
            .composerFieldStyle(focused)
            .onChange(of: selection) { _, selection in model.caret = Self.offsets(selection, in: model.text) }
            .onChange(of: model.caretMoves) {
                guard let caret = model.caret else { return }
                let text = model.text
                selection = TextSelection(insertionPoint: text.index(text.startIndex, offsetBy: min(caret.upperBound, text.count)))
            }
    }

    /// The selection as character offsets; a multiple selection by its outer bounds.
    private static func offsets(_ selection: TextSelection?, in text: String) -> Range<Int>? {
        guard let selection else { return nil }
        let range: Range<String.Index>? = switch selection.indices {
        case .selection(let range): range
        case .multiSelection(let ranges): ranges.ranges.first.flatMap { first in ranges.ranges.last.map { first.lowerBound..<$0.upperBound } }
        @unknown default: nil
        }
        guard let range else { return nil }
        let lower = text[..<min(range.lowerBound, text.endIndex)].count
        let upper = text[..<min(range.upperBound, text.endIndex)].count
        return lower..<max(lower, upper)
    }
}

private extension View {
    func composerFieldStyle(_ focused: FocusState<Bool>.Binding) -> some View {
        textStyle(.composer)
            .foregroundStyle(Palette.fg)
            .lineLimit(1...5)
            .focused(focused)
            .accessibilityLabel("Message")
    }
}
