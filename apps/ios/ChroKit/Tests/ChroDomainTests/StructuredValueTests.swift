import ChroAPI
import ChroDomain
import XCTest

/// conversation-view.tsx renderStructuredValue
final class StructuredValueTests: XCTestCase {
    func testScalars() {
        XCTAssertEqual(StructuredValue(.null), .muted("null"))
        XCTAssertEqual(StructuredValue(.string("  ")), .muted("\"\""))
        XCTAssertEqual(StructuredValue(.array([])), .muted("[]"))
        XCTAssertEqual(StructuredValue(.object([:])), .muted("{}"))
        XCTAssertEqual(StructuredValue(.string("plain")), .scalar("plain"))
        XCTAssertEqual(StructuredValue(.number(3)), .scalar("3"))
        XCTAssertEqual(StructuredValue(.number(0.5)), .scalar("0.5"))
        XCTAssertEqual(StructuredValue(.bool(false)), .scalar("false"))
    }

    func testAStringHoldingJsonReadsAsItsValue() {
        XCTAssertEqual(StructuredValue(.string(#" {"a": [1]} "#)), .fields([.init(key: "a", value: .items([.scalar("1")]))]))
        XCTAssertEqual(StructuredValue(.string("{not json}")), .scalar("{not json}"))
    }

    func testMultilineStrings() {
        XCTAssertEqual(StructuredValue(.string("a\nb")), .block("a\nb"))
        XCTAssertEqual(StructuredValue(.string("Status: 200\n{\"ok\":true}")),
                       .headed("Status: 200", .fields([.init(key: "ok", value: .scalar("true"))])))
        XCTAssertEqual(StructuredValue(.string("\n[1]")), .items([.scalar("1")]), "JSON after a blank line")
    }
}
