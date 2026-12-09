import ChroDiagrams
import ChroDomain
import SwiftUI
import UIKit

/// The expanded diagram (mermaid-expanded-view.ts): zoom by its buttons, a
/// pinch or a double tap, and pan. It opens as large as the screen holds.
struct DiagramViewer: View {
    let source: String
    let close: () -> Void
    @State private var zoom = DiagramZoom()

    var body: some View {
        DiagramReader(source: source) { state in
            ZStack(alignment: .topTrailing) {
                if case .drawn(let diagram) = state {
                    ZoomingDiagram(diagram: diagram, zoom: zoom).ignoresSafeArea()
                } else {
                    Color.clear
                }
                HStack(spacing: 2) {
                    control(.zoomIn, "Zoom in", isEnabled: ViewerZoom.diagram.canZoomIn(zoom.scale)) { zoom.set(ViewerZoom.diagram.zoomIn(zoom.scale)) }
                    control(.zoomOut, "Zoom out", isEnabled: ViewerZoom.diagram.canZoomOut(zoom.scale)) { zoom.set(ViewerZoom.diagram.zoomOut(zoom.scale)) }
                    control(.rotateCcw, "Reset zoom") { zoom.reset() }
                    control(.minimize2, "Close expanded view", action: close)
                }
                .padding(8)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(Self.ground.ignoresSafeArea())
    }

    /// `.cm-mermaid-modal`
    private static let ground = Palette.dynamic(ThemedColor(light: 0xFFFFFF, dark: 0x1E1E1E))

    private func control(_ icon: LucideName, _ label: String, isEnabled: Bool = true, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            DiagramControlGlyph(icon: icon).frame(width: 44, height: 44).contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!isEnabled)
        .opacity(isEnabled ? 1 : 0.4)
        .accessibilityLabel(label)
    }
}

/// `.cm-mermaid-control-btn`
struct DiagramControlGlyph: View {
    let icon: LucideName
    @Environment(\.colorScheme) private var colorScheme

    var body: some View {
        Icon(icon, size: 16, scales: false)
            .foregroundStyle(colorScheme == .dark ? Color(hex: 0xE5E5E5) : .white)
            .frame(width: 36, height: 36)
            .background(RoundedRectangle(cornerRadius: 4).fill(colorScheme == .dark ? Color.white.opacity(0.15) : Color.black.opacity(0.6)))
    }
}

/// The scale of the diagram on screen, for the buttons.
@MainActor @Observable
final class DiagramZoom {
    fileprivate(set) var scale = 1.0
    @ObservationIgnored fileprivate weak var view: DiagramScrollView?

    func set(_ scale: Double) { view?.setZoomScale(scale, animated: true) }
    func reset() { view?.setZoomScale(1, animated: true) }
}

private struct ZoomingDiagram: UIViewRepresentable {
    let diagram: Diagram
    let zoom: DiagramZoom

    func makeUIView(context: Context) -> DiagramScrollView {
        let view = DiagramScrollView()
        view.onZoom = { [zoom] in zoom.scale = $0 }
        zoom.view = view
        return view
    }

    func updateUIView(_ view: DiagramScrollView, context: Context) { view.diagram = diagram }
}

final class DiagramScrollView: UIScrollView, UIScrollViewDelegate {
    private let canvas = DiagramCanvasView()
    private var fitted = CGSize.zero
    var onZoom: (Double) -> Void = { _ in }

    var diagram: Diagram? {
        didSet {
            guard diagram != oldValue else { return }
            canvas.diagram = diagram
            if diagram?.size != oldValue?.size { fitted = .zero }
            setNeedsLayout()
        }
    }

    /// `p-6`
    private static let margin: CGFloat = 24

    init() {
        super.init(frame: .zero)
        delegate = self
        minimumZoomScale = ViewerZoom.diagram.minimum
        maximumZoomScale = ViewerZoom.diagram.maximum
        showsHorizontalScrollIndicator = false
        showsVerticalScrollIndicator = false
        contentInsetAdjustmentBehavior = .never
        addSubview(canvas)
        let tap = UITapGestureRecognizer(target: self, action: #selector(doubleTapped))
        tap.numberOfTapsRequired = 2
        addGestureRecognizer(tap)
        isAccessibilityElement = true
        accessibilityTraits = .image
        accessibilityIdentifier = "expanded-diagram"
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override var accessibilityLabel: String? {
        get { diagram?.title ?? "Mermaid diagram" }
        set {}
    }

    override var accessibilityValue: String? {
        get { ViewerZoom.percent(zoomScale) }
        set {}
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        fit()
        // Smaller than the screen, it stands in the middle.
        let inset = UIEdgeInsets(top: max(0, (bounds.height - contentSize.height) / 2), left: max(0, (bounds.width - contentSize.width) / 2), bottom: 0, right: 0)
        if contentInset != inset { contentInset = inset }
    }

    private func fit() {
        guard let diagram, bounds.size != fitted, bounds.width > 2 * Self.margin, bounds.height > 2 * Self.margin else { return }
        fitted = bounds.size
        let scale = min((bounds.width - 2 * Self.margin) / diagram.size.width, (bounds.height - 2 * Self.margin) / diagram.size.height)
        zoomScale = 1
        canvas.frame = CGRect(origin: .zero, size: CGSize(width: diagram.size.width * scale, height: diagram.size.height * scale))
        contentSize = canvas.frame.size
    }

    @objc private func doubleTapped(_ tap: UITapGestureRecognizer) {
        guard zoomScale == 1 else { return setZoomScale(1, animated: true) }
        let point = tap.location(in: canvas)
        zoom(to: CGRect(x: point.x - bounds.width / 4, y: point.y - bounds.height / 4, width: bounds.width / 2, height: bounds.height / 2), animated: true)
    }

    func viewForZooming(in scrollView: UIScrollView) -> UIView? { canvas }

    func scrollViewDidZoom(_ scrollView: UIScrollView) {
        onZoom(zoomScale)
        setNeedsLayout()
    }
}
