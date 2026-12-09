import ChroDomain
import Foundation
import XCTest

/// web-address.ts and markdown.tsx resolveSafeHref.
final class LinkDestinationTests: XCTestCase {
    func testWebAddresses() {
        XCTAssertEqual(WebAddress.resolve("chro-ai.com")?.absoluteString, "https://chro-ai.com")
        XCTAssertEqual(WebAddress.resolve(" chro-ai.com/dl?x=1 ")?.absoluteString, "https://chro-ai.com/dl?x=1")
        XCTAssertEqual(WebAddress.resolve("https://example.co.jp/a")?.absoluteString, "https://example.co.jp/a")
        XCTAssertEqual(WebAddress.resolve("http://localhost:3000")?.absoluteString, "http://localhost:3000")
        for text in ["README.md", "main.rs", "build.sh", "src/stock.ts", "chro-ai.com:8080", "mailto:a@b.com", "file:///x.com", "./a.com", "~/a.com",
                     "https://intranet/x", "npm run build", "a`b.com", "chro", "-a.com", ""] {
            XCTAssertNil(WebAddress.resolve(text), text)
        }
    }

    func testDestinations() {
        XCTAssertEqual(LinkDestination("https://example.com"), .web(URL(string: "https://example.com")!))
        XCTAssertEqual(LinkDestination("chro-ai.com"), .web(URL(string: "https://chro-ai.com")!))
        XCTAssertEqual(LinkDestination("mailto:a@b.com"), .web(URL(string: "mailto:a@b.com")!))
        XCTAssertEqual(LinkDestination("tel:+81312345678"), .web(URL(string: "tel:+81312345678")!))
        XCTAssertEqual(LinkDestination("https://intranet/x"), .web(URL(string: "https://intranet/x")!))
        XCTAssertEqual(LinkDestination("~/notes/r.html"), .path("~/notes/r.html"))
        XCTAssertEqual(LinkDestination("docs/%E5%9B%B3.png"), .path("docs/図.png"), "a path is probed decoded")
        XCTAssertEqual(LinkDestination("src/a.ts:12"), .path("src/a.ts:12"))
        XCTAssertEqual(LinkDestination("notes:12"), .path("notes:12"), "shaped like a scheme, but a position")
        XCTAssertEqual(LinkDestination("javascript:alert(1)"), .path("javascript:alert(1)"), "not an address it opens; the probe finds no such file")
        XCTAssertEqual(LinkDestination("#section"), .anchor)
    }
}

/// markdown-image-source.ts
final class MarkdownImageSourceTests: XCTestCase {
    func testSources() {
        XCTAssertEqual(MarkdownImageSource(" https://example.com/a.png "), .remote(URL(string: "https://example.com/a.png")!))
        XCTAssertEqual(MarkdownImageSource("data:image/png;base64,QUJD"), .inline(Data("ABC".utf8)))
        XCTAssertEqual(MarkdownImageSource("data:image/svg+xml,%3Csvg%2F%3E"), .inline(Data("<svg/>".utf8)))
        XCTAssertEqual(MarkdownImageSource("/wt/.chro-context/ab.png"), .attached(".chro-context/ab.png"))
        XCTAssertEqual(MarkdownImageSource(".chro-context/ab.png"), .attached(".chro-context/ab.png"))
        XCTAssertEqual(MarkdownImageSource("/tmp/a%20b.png"), .absolute("/tmp/a b.png"))
        XCTAssertEqual(MarkdownImageSource(#"C:\out\a.png"#), .absolute(#"C:\out\a.png"#))
        XCTAssertEqual(MarkdownImageSource("docs/a.png"), .relative("docs/a.png"))
        XCTAssertEqual(MarkdownImageSource("~/a.png"), .relative("~/a.png"), "only resolution expands the home folder")
        XCTAssertEqual(MarkdownImageSource("//host/a.png"), .relative("//host/a.png"))
        XCTAssertEqual(MarkdownImageSource(""), .unusable)
        XCTAssertEqual(MarkdownImageSource("data:image/png;base64,%%%"), .unusable)
    }

    func testTheChipsLabel() {
        XCTAssertEqual(MarkdownImageSource.chipLabel(alt: "", source: "docs/images/stock.png"), "stock.png")
        XCTAssertEqual(MarkdownImageSource.chipLabel(alt: "before / after", source: "x.png"), " after")
        XCTAssertEqual(MarkdownImageSource.chipLabel(alt: "", source: "a-very-long-image-file-name.png"), "a-very-long-image-fil...")
        XCTAssertEqual(MarkdownImageSource.chipLabel(alt: "", source: ""), "image")
    }
}

/// use-path-link.tsx retryDelay.
final class RetryBackoffTests: XCTestCase {
    func testTheDelayDoublesUpToThirtySeconds() {
        XCTAssertEqual((1...8).map(RetryBackoff.delay(afterFailures:)),
                       [1, 2, 4, 8, 16, 30, 30, 30].map { Duration.seconds($0) })
        XCTAssertEqual(RetryBackoff.delay(afterFailures: 500), .seconds(30))
    }
}
