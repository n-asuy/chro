import ChroDomain
import Foundation

/// `/rpc/cli-status`: chro's server and the agent CLIs on the desktop's PATH.
public struct CliStatus: Equatable, Sendable {
    public struct Agent: Equatable, Sendable, Identifiable {
        /// The manifest name, e.g. `claude`.
        public var name: String
        public var found: Bool
        public var path: String?
        public var source: String?
        public var version: String?
        public var installHint: String
        public var id: String { name }

        public init(name: String, found: Bool, path: String?, source: String?, version: String?, installHint: String) {
            self.name = name
            self.found = found
            self.path = path
            self.source = source
            self.version = version
            self.installHint = installHint
        }
    }

    public var agents: [Agent]
    public var serverVersion: String
    public var latestRelease: String?
    public var updateAvailable: Bool

    public init(agents: [Agent], serverVersion: String, latestRelease: String?, updateAvailable: Bool) {
        self.agents = agents
        self.serverVersion = serverVersion
        self.latestRelease = latestRelease
        self.updateAvailable = updateAvailable
    }
}

/// The feedback menu's categories (feedback/feedback-api.ts).
public enum FeedbackCategory: String, Sendable, CaseIterable {
    case feedback, bug, feature
}

/// Agent status and feedback.
public protocol SystemService: Sendable {
    /// GET /rpc/cli-status.
    func cliStatus() async throws -> CliStatus
    /// POST <cloud API>/feedback; throws with the response text when refused.
    func submitFeedback(category: FeedbackCategory, message: String) async throws
}

/// Sends feedback to the cloud API the desktop posts to (`apps/api`), not
/// through the paired desktop. The live SystemService uses it.
public struct CloudFeedbackSender: Sendable {
    public static let endpoint = URL(string: "https://api.chro-ai.com/feedback")!

    public var endpoint: URL
    public var appVersion: String?
    public var session: URLSession

    public init(endpoint: URL = CloudFeedbackSender.endpoint, appVersion: String?, session: URLSession = .shared) {
        self.endpoint = endpoint
        self.appVersion = appVersion
        self.session = session
    }

    public struct Failure: Error, Equatable, LocalizedError {
        public var message: String
        public var errorDescription: String? { message }
    }

    public func send(category: FeedbackCategory, message: String) async throws {
        var request = URLRequest(url: endpoint)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        var body: [String: String] = ["category": category.rawValue, "message": message, "platform": "ios"]
        if let appVersion { body["appVersion"] = appVersion }
        request.httpBody = try JSONSerialization.data(withJSONObject: body, options: [.sortedKeys])
        let (data, response) = try await session.data(for: request)
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        guard (200..<300).contains(status) else {
            let text = String(data: data, encoding: .utf8) ?? ""
            throw Failure(message: text.isEmpty ? "Feedback request failed with status \(status)" : text)
        }
    }
}
