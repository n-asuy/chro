import ChroDiagrams
import ChroDomain
import SwiftUI

/// A diagram in a Markdown file (mermaid-plugin.ts `MermaidWidget`): at its own
/// size, or the width at hand. The desktop's hover controls stay in view.
struct FileDiagram: View {
    let source: String
    /// Shows the lines to edit; nil in a file that cannot be edited.
    let edit: (() -> Void)?
    @State private var isExpanded = false

    var body: some View {
        DiagramReader(source: source) { state in
            content(state)
                .frame(maxWidth: .infinity, minHeight: 100)
                .overlay(alignment: .topTrailing) {
                    HStack(spacing: 2) {
                        if case .drawn = state { control(.maximize2, "Expand diagram") { isExpanded = true } }
                        if let edit { control(.pencil, "Edit source", action: edit) }
                    }
                    .padding(.trailing, -4)
                }
        }
        .fullScreenCover(isPresented: $isExpanded) { DiagramViewer(source: source) { isExpanded = false } }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("diagram-block")
    }

    @ViewBuilder private func content(_ state: DiagramState) -> some View {
        switch state {
        case .drawing:
            DiagramProgress(size: 13).padding(24)
        case .drawn(let diagram):
            DiagramButton(diagram: diagram) { isExpanded = true }
                .aspectRatio(diagram.size, contentMode: .fit)
                .frame(maxWidth: diagram.size.width)
        case .failed(let failure):
            Text("Mermaid Error: \(message(failure))")
                .textStyle(.code(13))
                .foregroundStyle(Self.errorText)
                .padding(.horizontal, 16).padding(.vertical, 12)
                .padding(.trailing, edit == nil ? 0 : 36)
                .frame(maxWidth: .infinity, minHeight: 100, alignment: .leading)
                .background(RoundedRectangle(cornerRadius: 4).fill(Self.errorGround))
        }
    }

    private func message(_ failure: DiagramFailure) -> String {
        switch failure {
        case .invalid(nil): "Invalid mermaid syntax"
        case .invalid(let message?): message
        case .unresponsive: "Failed to render diagram"
        }
    }

    private func control(_ icon: LucideName, _ label: String, action: @escaping () -> Void) -> some View {
        Button(action: action) { DiagramControlGlyph(icon: icon).frame(width: 44, height: 44).contentShape(Rectangle()) }
            .buttonStyle(.plain)
            .accessibilityLabel(label)
    }

    /// `.cm-mermaid-error`
    private static let errorGround = Palette.dynamic(ThemedColor(light: 0xFEF2F2, dark: 0x2D1515))
    private static let errorText = Palette.dynamic(ThemedColor(light: 0xDC2626, dark: 0xF87171))
}
