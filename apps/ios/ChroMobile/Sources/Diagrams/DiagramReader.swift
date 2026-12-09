import ChroDiagrams
import SwiftUI
import UIKit

extension DiagramRenderer {
    /// The app's one renderer; labels are set in the app's font.
    static let shared = DiagramRenderer(font: Bundle.main.url(forResource: "InterVariable", withExtension: "ttf"))
}

extension EnvironmentValues {
    /// The text on screen is still being written: its last code block may not be whole.
    @Entry var isTextStreaming = false
}

enum DiagramState: Equatable {
    case drawing
    case drawn(Diagram)
    case failed(DiagramFailure)

    init(_ outcome: Result<Diagram, DiagramFailure>?) {
        switch outcome {
        case nil: self = .drawing
        case .success(let diagram)?: self = .drawn(diagram)
        case .failure(let failure)?: self = .failed(failure)
        }
    }

    var isSettled: Bool { self != .drawing }
}

/// Shows a diagram in the theme on screen as its drawing becomes known. The
/// reader's place holds when it arrives; a change of theme keeps the old
/// drawing until the new one is there.
struct DiagramReader<Content: View>: View {
    let source: String
    @ViewBuilder let content: (DiagramState) -> Content
    @Environment(\.colorScheme) private var colorScheme
    @State private var last: Last?
    @State private var place = DiagramPlace()

    private struct Last {
        var source: String
        var outcome: Result<Diagram, DiagramFailure>
    }

    var body: some View {
        let request = DiagramRequest(source: source, appearance: colorScheme == .dark ? .dark : .light)
        let state = DiagramState(DiagramRenderer.shared.known(request) ?? (last?.source == source ? last?.outcome : nil))
        content(state)
            .keepingReadersPlace(when: state.isSettled)
            .background(DiagramPlace.Marker(place: place))
            .task(id: request) {
                do {
                    last = Last(source: source, outcome: .success(try await DiagramRenderer.shared.diagram(request) { [place] in place.distance }))
                } catch let failure as DiagramFailure {
                    last = Last(source: source, outcome: .failure(failure))
                } catch {
                    // Nobody looks at it any more.
                }
            }
    }
}

/// Where a diagram stands on the screen.
@MainActor
final class DiagramPlace {
    private weak var view: UIView?

    /// How far it is from being on screen.
    var distance: CGFloat {
        guard let view, let window = view.window else { return .infinity }
        let frame = view.convert(view.bounds, to: window)
        return max(0, window.bounds.minY - frame.maxY, frame.minY - window.bounds.maxY)
    }

    struct Marker: UIViewRepresentable {
        let place: DiagramPlace

        func makeUIView(context: Context) -> UIView {
            let view = UIView()
            view.isUserInteractionEnabled = false
            place.view = view
            return view
        }

        func updateUIView(_ view: UIView, context: Context) {}
    }
}
