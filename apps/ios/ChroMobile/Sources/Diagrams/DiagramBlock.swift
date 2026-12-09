import ChroDiagrams
import ChroDomain
import SwiftUI

/// A diagram in a reply (markdown.tsx `MermaidCodeBlock`): drawn or as its
/// source, as wide as the text. A tap opens it on the whole screen.
struct DiagramBlock<Source: View>: View {
    let source: String
    /// The reader is being shown something in its source (a find match).
    let showsSource: Bool
    @ViewBuilder let sourceText: () -> Source
    @State private var mode = Mode.rendered
    @State private var isExpanded = false

    private enum Mode: String, CaseIterable {
        case rendered = "Rendered"
        case raw = "Raw"
    }

    static var failureText: String { "Unable to render Mermaid diagram. Switch to Raw to inspect the source." }

    var body: some View {
        DiagramReader(source: source) { state in
            VStack(alignment: .leading, spacing: 0) {
                header(state)
                Rectangle().fill(Palette.border.opacity(0.5)).frame(height: 1)
                if shown == .raw || state.failure != nil {
                    sourceText().padding(12).frame(maxWidth: .infinity, alignment: .leading)
                } else {
                    drawing(state).padding(12)
                }
                if state.failure != nil, shown == .rendered {
                    Rectangle().fill(Palette.border.opacity(0.5)).frame(height: 1)
                    Text(Self.failureText)
                        .textStyle(TextStyle(size: 12)).foregroundStyle(Palette.destructive)
                        .fixedSize(horizontal: false, vertical: true)
                        .padding(.horizontal, 12).padding(.vertical, 8)
                }
            }
            .background(Palette.muted.opacity(0.2))
            .clipShape(RoundedRectangle(cornerRadius: 4))
            .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.border.opacity(0.5)))
        }
        .fullScreenCover(isPresented: $isExpanded) { DiagramViewer(source: source) { isExpanded = false } }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("diagram-block")
    }

    private var shown: Mode { showsSource ? .raw : mode }

    private func header(_ state: DiagramState) -> some View {
        HStack(spacing: 4) {
            Text("Mermaid")
                .textStyle(TextStyle(size: 11, weight: 500, tracking: 0.025, uppercase: true))
                .foregroundStyle(Palette.t300)
            Spacer(minLength: 0)
            if shown == .rendered, case .drawn = state {
                Button { isExpanded = true } label: {
                    Icon(.maximize2, size: 14)
                        .frame(width: 24, height: 24)
                        .background(RoundedRectangle(cornerRadius: 4).fill(Palette.bg.opacity(0.8)))
                        .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.border.opacity(0.6)))
                        .contentShape(Rectangle().inset(by: -10))
                }
                .buttonStyle(.plain)
                .foregroundStyle(Palette.t300)
                .accessibilityLabel("Expand diagram")
                .padding(.trailing, 8)
            }
            HStack(spacing: 2) {
                ForEach(Mode.allCases, id: \.self) { choice in
                    let isOn = shown == choice
                    Button { mode = choice } label: {
                        Text(choice.rawValue)
                            .textStyle(TextStyle(size: 11))
                            .foregroundStyle(isOn ? Palette.fg : Palette.t300)
                            .padding(.horizontal, 8).padding(.vertical, 3)
                            .background(RoundedRectangle(cornerRadius: 4).fill(isOn ? Palette.muted : .clear))
                            .padding(.vertical, 12)
                            .contentShape(Rectangle())
                            .padding(.vertical, -12)
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(isOn ? .isSelected : [])
                }
            }
            .padding(2)
            .background(RoundedRectangle(cornerRadius: 4).fill(Palette.bg.opacity(0.8)))
            .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.border.opacity(0.6)))
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 6)
        .background(Palette.muted.opacity(0.3))
    }

    @ViewBuilder private func drawing(_ state: DiagramState) -> some View {
        if case .drawn(let diagram) = state {
            // `min-w-full h-auto`: as wide as the block, however wide it is itself.
            DiagramButton(diagram: diagram) { isExpanded = true }
                .aspectRatio(diagram.size, contentMode: .fit)
                .frame(maxWidth: .infinity)
        } else {
            DiagramProgress(size: 12)
        }
    }
}

extension DiagramState {
    var failure: DiagramFailure? { if case .failed(let failure) = self { failure } else { nil } }
}

/// The drawing; a tap opens it on the whole screen.
struct DiagramButton: View {
    let diagram: Diagram
    let action: () -> Void

    var body: some View {
        Button(action: action) { DiagramCanvas(diagram: diagram).contentShape(Rectangle()) }
            .buttonStyle(.plain)
            .accessibilityElement()
            .accessibilityLabel(diagram.title ?? "Mermaid diagram")
            .accessibilityHint("Expand diagram")
            .accessibilityAddTraits([.isButton, .isImage])
            .accessibilityAction(.default, action)
            .accessibilityIdentifier("diagram")
    }
}

/// "Rendering diagram..."
struct DiagramProgress: View {
    let size: CGFloat

    var body: some View {
        HStack(spacing: 6) {
            LoaderCircle(size: 14)
            Text("Rendering diagram...").textStyle(TextStyle(size: size)).foregroundStyle(Palette.t300)
        }
        .accessibilityElement(children: .combine)
    }
}
