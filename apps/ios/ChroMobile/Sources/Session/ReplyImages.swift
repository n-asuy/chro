import ChroDomain
import ChroServices
import ImageIO
import SwiftUI
import UIKit

/// An image an agent wrote into its reply (markdown.tsx `MarkdownImage`): shown
/// at reading size, since it is the content rather than a reference to it. An
/// absolute path loads at once; a relative one waits on resolution, loading and
/// not missing until it resolves. A file opens in the file screen on tap.
struct ReplyImageView: View {
    let alt: String
    let source: String
    @Environment(\.conversationReferences) private var references
    @Environment(\.pathLinkScope) private var scope
    @Environment(\.externalScreens) private var external
    @Environment(Router.self) private var router
    @Environment(SheetPresenter.self) private var sheets
    /// The last image found: shown on after its bytes gave way to others.
    @State private var kept: ReplyImage?

    var body: some View {
        let parsed = MarkdownImageSource(source)
        let label = MarkdownImageSource.chipLabel(alt: alt, source: source)
        let known = scope.flatMap { references?.image(parsed, in: $0) } ?? .missing
        let answer = known == .unknown ? kept.map(ReferenceAnswer.found) ?? .unknown : known
        Group {
            switch answer {
            case .unknown:
                ImageChip(state: .loading, label: label)
            case .missing:
                ImageChip(state: .missing, label: label)
            case .found(let image):
                if case .attached = parsed {
                    AttachedImageChip(image: image, label: label)
                } else {
                    picture(image, label: label)
                }
            }
        }
        .keepingReadersPlace(when: answer.value != nil)
        .onChange(of: known.value, initial: true) { _, image in if let image { kept = image } }
        .task(id: ReferenceTask(source: source, scope: scope)) {
            // Streamed text passes through prefixes of the path that name nothing.
            guard let scope, (try? await Task.sleep(for: .milliseconds(150))) != nil else { return }
            await references?.resolveImage(parsed, in: scope)
        }
    }

    private struct ReferenceTask: Equatable {
        var source: String
        var scope: PathLinks.Scope?
    }

    @ViewBuilder private func picture(_ image: ReplyImage, label: String) -> some View {
        if let drawn = DrawnImage.make(image.data) {
            let picture = drawn.view
                .clipShape(RoundedRectangle(cornerRadius: 6))
                .overlay(RoundedRectangle(cornerRadius: 6).strokeBorder(Palette.border.opacity(0.5)))
                // `max-h-[480px] max-w-full object-contain`: scaled down to fit, never up.
                .aspectRatio(drawn.size, contentMode: .fit)
                .frame(maxWidth: min(drawn.size.width, 480 * drawn.size.width / drawn.size.height), alignment: .leading)
            if let target = image.target {
                Button { PathLinks.open(target, router: router, sheets: sheets, external: external) } label: { picture.contentShape(Rectangle()) }
                    .buttonStyle(.plain)
                    .accessibilityLabel(alt.isEmpty ? label : alt)
                    .accessibilityAddTraits(.isImage)
                    .accessibilityIdentifier("reply-image:\(target.path)")
            } else {
                // Not a file of a checkout (the web, or a host path outside them): nothing to open it in.
                picture.accessibilityElement().accessibilityLabel(alt.isEmpty ? label : alt).accessibilityAddTraits(.isImage)
                    .accessibilityIdentifier("reply-image:\(source)")
            }
        } else {
            ImageChip(state: .missing, label: label)
        }
    }
}

/// Stands in for an image that cannot be shown (yet): a spinner while it is
/// being located, a "?" once it is known not to exist.
private struct ImageChip: View {
    enum State: String { case loading, missing }
    let state: State
    let label: String

    var body: some View {
        ChipFrame(label: label, detail: nil) {
            switch state {
            case .loading: LoaderCircle(size: 20)
            case .missing: Icon(.circleHelp, size: 20)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(label)
        .accessibilityValue(state == .loading ? "In progress..." : "")
        .accessibilityIdentifier("image-\(state.rawValue)")
    }
}

/// An image the user attached, echoed by the agent: a thumbnail with its name and format.
private struct AttachedImageChip: View {
    let image: ReplyImage
    let label: String

    var body: some View {
        let name = image.fileName.map { MarkdownImageSource.chipLabel(alt: "", source: $0) } ?? label
        ChipFrame(label: name, detail: image.format?.uppercased()) {
            if let drawn = DrawnImage.make(image.data) {
                drawn.view.scaledToFill()
            } else {
                Icon(.circleHelp, size: 20)
            }
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(name)
        .accessibilityAddTraits(.isImage)
        .accessibilityIdentifier("image-attached")
    }
}

private struct ChipFrame<Thumbnail: View>: View {
    let label: String
    let detail: String?
    @ViewBuilder let thumbnail: () -> Thumbnail

    var body: some View {
        HStack(spacing: 6) {
            thumbnail()
                .foregroundStyle(Palette.t300)
                .frame(width: 40, height: 40)
                .clipShape(RoundedRectangle(cornerRadius: 4))
            VStack(alignment: .leading, spacing: 0) {
                Text(label).textStyle(TextStyle(size: 12)).foregroundStyle(Palette.t300)
                if let detail { Text(detail).textStyle(TextStyle(size: 10)).foregroundStyle(Palette.t300.opacity(0.7)) }
            }
            .lineLimit(1)
            .frame(maxWidth: 120, alignment: .leading)
            .fixedSize(horizontal: true, vertical: false)
        }
        .padding(.horizontal, 6)
        .padding(.vertical, 4)
        .background(RoundedRectangle(cornerRadius: 4).fill(Palette.muted))
        .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(Palette.border))
    }
}

/// An image's bytes as something to draw, decoded once at the size a screen shows.
@MainActor
final class DrawnImage {
    enum Kind {
        case bitmap(UIImage)
        case vector(String)
    }

    let kind: Kind
    /// Its own size: a bitmap's pixels as points, as a browser lays it out.
    let size: CGSize

    private init(kind: Kind, size: CGSize) {
        self.kind = kind
        self.size = size
    }

    /// Decoded images, by their bytes; the system takes them back under memory pressure.
    private static let cache: NSCache<NSData, DrawnImage> = {
        let cache = NSCache<NSData, DrawnImage>()
        cache.countLimit = 32
        return cache
    }()

    /// As wide as a phone's text column at 3x.
    private static let maximumPixels = 1_290

    /// Nil for bytes that are no image.
    static func make(_ data: Data) -> DrawnImage? {
        let key = data as NSData
        if let known = cache.object(forKey: key) { return known }
        guard let made = bitmap(data) ?? vector(data) else { return nil }
        cache.setObject(made, forKey: key)
        return made
    }

    private static func bitmap(_ data: Data) -> DrawnImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = properties[kCGImagePropertyPixelWidth] as? CGFloat, let height = properties[kCGImagePropertyPixelHeight] as? CGFloat,
              width > 0, height > 0,
              let image = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                  kCGImageSourceCreateThumbnailFromImageAlways: true, kCGImageSourceCreateThumbnailWithTransform: true,
                  kCGImageSourceThumbnailMaxPixelSize: min(CGFloat(maximumPixels), max(width, height)),
              ] as CFDictionary)
        else { return nil }
        // The transform may have turned it; its sides keep the thumbnail's proportions.
        let turned = (image.width > image.height) != (width > height)
        return DrawnImage(kind: .bitmap(UIImage(cgImage: image)), size: turned ? CGSize(width: height, height: width) : CGSize(width: width, height: height))
    }

    private static func vector(_ data: Data) -> DrawnImage? {
        guard let svg = String(data: data, encoding: .utf8), svg.contains("<svg"), let size = VectorImageSize.of(svg) else { return nil }
        return DrawnImage(kind: .vector(svg), size: CGSize(width: size.width, height: size.height))
    }

    @ViewBuilder var view: some View {
        switch kind {
        case .bitmap(let image): Image(uiImage: image).resizable().interpolation(.high)
        case .vector(let svg): VectorImageView(svg: svg)
        }
    }
}
