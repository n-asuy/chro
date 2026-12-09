import ChroAPI
import Foundation

/// A tool's argument or result as the conversation lays it out
/// (conversation-view.tsx renderStructuredValue). A string that holds JSON
/// reads as that JSON, also below a heading line.
public indirect enum StructuredValue: Equatable, Sendable {
    public struct Field: Equatable, Sendable {
        public var key: String
        public var value: StructuredValue

        public init(key: String, value: StructuredValue) {
            self.key = key
            self.value = value
        }
    }

    /// Nothing to show: `null`, `""`, `[]`, `{}`.
    case muted(String)
    case scalar(String)
    /// Several lines, boxed.
    case block(String)
    case headed(String, StructuredValue)
    case items([StructuredValue])
    case fields([Field])

    public init(_ value: JSONValue) {
        switch value {
        case .null:
            self = .muted("null")
        case .bool(let flag):
            self = .scalar(flag ? "true" : "false")
        case .number(let number):
            self = .scalar(number.rounded() == number && abs(number) < 1e15 ? String(Int(number)) : String(number))
        case .array(let items):
            self = items.isEmpty ? .muted("[]") : .items(items.map(StructuredValue.init))
        case .object(let object):
            self = object.isEmpty ? .muted("{}") : .fields(object.keys.sorted().map { Field(key: $0, value: StructuredValue(object[$0] ?? .null)) })
        case .string(let text):
            self = Self.string(text)
        }
    }

    private static func string(_ text: String) -> StructuredValue {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return .muted("\"\"") }
        if let value = json(trimmed) { return StructuredValue(value) }
        guard text.contains("\n") else { return .scalar(text) }
        let lines = text.replacingOccurrences(of: "\r\n", with: "\n").components(separatedBy: "\n")
        let rest = lines.dropFirst().joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines)
        guard let value = json(rest) else { return .block(text) }
        return lines[0].trimmingCharacters(in: .whitespaces).isEmpty ? StructuredValue(value) : .headed(lines[0], StructuredValue(value))
    }

    private static func json(_ text: String) -> JSONValue? {
        guard (text.hasPrefix("{") && text.hasSuffix("}")) || (text.hasPrefix("[") && text.hasSuffix("]")) else { return nil }
        return try? JSONDecoder().decode(JSONValue.self, from: Data(text.utf8))
    }
}
