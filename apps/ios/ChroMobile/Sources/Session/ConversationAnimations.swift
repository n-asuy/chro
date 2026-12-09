import ChroDomain
import SwiftUI
import UIKit

/// The live label's sweep (components/text-shimmer.tsx): a resting grey with a
/// highlight crossing it left to right every 2 seconds.
///
/// Drawn by a layer animation: SwiftUI would walk the whole conversation on
/// every frame of an animation of its own, and a run works for minutes.
struct TextShimmer: View {
    let text: String
    var style: TextStyle = TextStyle(size: 14, weight: 500)
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        // The text sizes the view; the sweep is drawn in its place.
        Text(text)
            .textStyle(style)
            .lineLimit(1)
            .hidden()
            .overlay { Sweep(text: text, font: style.uiFont(dynamicTypeSize), tracking: style.tracking) }
            .accessibilityElement()
            .accessibilityLabel(text)
    }

    private struct Sweep: UIViewRepresentable {
        let text: String
        let font: UIFont
        let tracking: CGFloat

        func makeUIView(context: Context) -> SweepView { SweepView() }

        func updateUIView(_ view: SweepView, context: Context) {
            view.set(NSAttributedString(string: text, attributes: [.font: font, .kern: tracking * font.pointSize]))
        }
    }

    final class SweepView: UIView {
        private let resting = UILabel()
        private let highlight = CAGradientLayer()
        private let stencil = UILabel()
        private var sweptWidth: CGFloat = 0

        override init(frame: CGRect) {
            super.init(frame: frame)
            isUserInteractionEnabled = false
            isAccessibilityElement = false
            accessibilityElementsHidden = true
            for label in [resting, stencil] { label.lineBreakMode = .byTruncatingTail }
            addSubview(resting)
            highlight.startPoint = CGPoint(x: 0, y: 0.5)
            highlight.endPoint = CGPoint(x: 1, y: 0.5)
            highlight.locations = [0.4, 0.5, 0.6]
            let sweep = CALayer()
            sweep.addSublayer(highlight)
            sweep.mask = stencil.layer
            layer.addSublayer(sweep)
            registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: SweepView, _) in view.tint() }
            tint()
        }

        @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not loaded from a nib") }

        func set(_ text: NSAttributedString) {
            guard resting.attributedText?.isEqual(to: text) != true else { return }
            resting.attributedText = text
            stencil.attributedText = text
            setNeedsLayout()
        }

        private func tint() {
            resting.textColor = UIColor(Palette.shimmerBase).resolvedColor(with: traitCollection)
            let color = UIColor(Palette.fg).resolvedColor(with: traitCollection)
            highlight.colors = [color.withAlphaComponent(0).cgColor, color.cgColor, color.withAlphaComponent(0).cgColor]
        }

        override func layoutSubviews() {
            super.layoutSubviews()
            resting.frame = bounds
            stencil.frame = bounds
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            highlight.superlayer?.frame = bounds
            highlight.bounds = CGRect(x: 0, y: 0, width: bounds.width * ConversationLayout.shimmerGradientScale, height: bounds.height)
            highlight.position.y = bounds.midY
            CATransaction.commit()
            sweep()
        }

        /// Leaving the window removes a layer's animations.
        override func didMoveToWindow() {
            super.didMoveToWindow()
            sweptWidth = 0
            if window != nil { sweep() }
        }

        private func sweep() {
            guard window != nil, bounds.width > 0, bounds.width != sweptWidth else { return }
            sweptWidth = bounds.width
            let animation = CABasicAnimation(keyPath: "position.x")
            animation.fromValue = ConversationLayout.shimmerHighlightCenter(width: bounds.width, phase: 0)
            animation.toValue = ConversationLayout.shimmerHighlightCenter(width: bounds.width, phase: 1)
            animation.duration = 2
            animation.repeatCount = .infinity
            animation.isRemovedOnCompletion = false
            highlight.add(animation, forKey: "sweep")
        }
    }
}

/// The loader-circle turning once a second, as a layer animation (`TextShimmer` says why).
struct LoaderCircle: View {
    let size: CGFloat
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let side = (size * min(Icon.maximumScale, Typography.scale(dynamicTypeSize))).rounded()
        Turning().frame(width: side, height: side).accessibilityHidden(true)
    }

    private struct Turning: UIViewRepresentable {
        func makeUIView(context: Context) -> TurningView {
            let view = TurningView(image: UIImage(named: "Lucide/\(LucideName.loaderCircle.rawValue)")?.withRenderingMode(.alwaysTemplate))
            view.tintColor = UIColor(Palette.t300)
            view.contentMode = .scaleAspectFit
            view.setContentHuggingPriority(.defaultLow, for: .horizontal)
            view.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
            view.setContentCompressionResistancePriority(.defaultLow, for: .vertical)
            return view
        }

        func updateUIView(_ view: TurningView, context: Context) {}
    }

    final class TurningView: UIImageView {
        override func didMoveToWindow() {
            super.didMoveToWindow()
            guard window != nil else { return }
            let animation = CABasicAnimation(keyPath: "transform.rotation.z")
            animation.fromValue = 0
            animation.toValue = 2 * Double.pi
            animation.duration = 1
            animation.repeatCount = .infinity
            animation.isRemovedOnCompletion = false
            layer.add(animation, forKey: "turn")
        }
    }
}
