import CoreGraphics
import Foundation

/// The library's theme, as the desktop picks it by the app's (markdown.tsx `getSessionMermaid`).
public enum DiagramAppearance: String, Sendable {
    case light = "default"
    case dark
}

public struct DiagramRequest: Hashable, Sendable {
    public var source: String
    public var appearance: DiagramAppearance

    public init(source: String, appearance: DiagramAppearance) {
        self.source = source
        self.appearance = appearance
    }
}

/// A diagram as a single vector page with a transparent ground.
public struct Diagram: Equatable, Sendable {
    public var pdf: Data
    /// Its own size, in points.
    public var size: CGSize
    /// The title its author gave it for screen readers.
    public var title: String?

    /// Its one page is the drawing; a page does not keep its document.
    public var document: CGPDFDocument? { CGDataProvider(data: pdf as CFData).flatMap(CGPDFDocument.init) }
}

public enum DiagramFailure: Error, Equatable, Sendable {
    /// The source is no diagram; the library's words, where it has any.
    case invalid(String?)
    /// The library did not answer in time.
    case unresponsive
}
