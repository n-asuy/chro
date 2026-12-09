import ChroDiagrams
import SwiftUI
import UIKit

/// A diagram filling its frame, drawn from its vector page in tiles: only what
/// is on screen takes memory, off the main thread, sharp at every zoom.
struct DiagramCanvas: UIViewRepresentable {
    let diagram: Diagram

    func makeUIView(context: Context) -> DiagramCanvasView { DiagramCanvasView() }
    func updateUIView(_ view: DiagramCanvasView, context: Context) { view.diagram = diagram }
}

final class DiagramCanvasView: UIView {
    var diagram: Diagram? {
        didSet {
            guard diagram != oldValue else { return }
            (layer as? DiagramLayer)?.document = diagram?.document
            layer.setNeedsDisplay()
        }
    }

    override class var layerClass: AnyClass { DiagramLayer.self }

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = false
        backgroundColor = .clear
        isUserInteractionEnabled = false
        layer.needsDisplayOnBoundsChange = true
        guard let tiles = layer as? CATiledLayer else { return }
        tiles.tileSize = CGSize(width: 1_024, height: 1_024)
        // Up to eight times its size.
        tiles.levelsOfDetailBias = 3
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func didMoveToWindow() {
        super.didMoveToWindow()
        layer.contentsScale = traitCollection.displayScale
    }
}

/// Draws off the main thread, so it is no view's delegate.
private final class DiagramLayer: CATiledLayer {
    private let lock = NSLock()
    nonisolated(unsafe) private var kept: CGPDFDocument?

    var document: CGPDFDocument? {
        get { lock.withLock { kept } }
        set { lock.withLock { kept = newValue } }
    }

    override class func fadeDuration() -> CFTimeInterval { 0 }

    override func draw(in context: CGContext) {
        guard let document, let page = document.page(at: 1) else { return }
        let box = page.getBoxRect(.mediaBox)
        guard box.width > 0, box.height > 0 else { return }
        context.translateBy(x: 0, y: bounds.height)
        context.scaleBy(x: bounds.width / box.width, y: -bounds.height / box.height)
        context.drawPDFPage(page)
    }
}
