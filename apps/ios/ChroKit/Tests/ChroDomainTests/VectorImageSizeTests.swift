import ChroDomain
import XCTest

/// The size a browser gives an SVG image.
final class VectorImageSizeTests: XCTestCase {
    private func size(_ svg: String) -> [Double]? { VectorImageSize.of(svg).map { [$0.width, $0.height] } }

    func testSizes() {
        XCTAssertEqual(size(#"<?xml version="1.0"?><svg xmlns="x" width="240" height="120px"><rect width="5"/></svg>"#), [240, 120])
        XCTAssertEqual(size(#"<svg viewBox="0 0 96 48"/>"#), [96, 48])
        XCTAssertEqual(size(#"<svg width="100%" viewBox='0,0,96,48'>"#), [96, 48], "a share of the page is no size")
        XCTAssertEqual(size(#"<svg width="192" viewBox="0 0 96 48">"#), [192, 96], "the other side follows the proportions")
        XCTAssertEqual(size(#"<svg height="24" viewBox="0 0 96 48">"#), [48, 24])
        XCTAssertEqual(size("<svg>"), [300, 150])
        XCTAssertNil(size("no image"))
    }
}
