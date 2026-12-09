import ChroDomain
import Foundation

/// SystemService over the paired desktop: `/rpc/cli-status`
/// (lib/cli-status-client.ts). Feedback goes where the desktop sends it
/// (feedback/feedback-api.ts): the cloud API, not the paired desktop.
final class SystemLiveService: SystemService, @unchecked Sendable {
    private let calls: PanelLiveCalls
    private let feedback: CloudFeedbackSender

    init(calls: PanelLiveCalls, feedback: CloudFeedbackSender) {
        self.calls = calls
        self.feedback = feedback
    }

    func cliStatus() async throws -> CliStatus {
        let wire = try calls.decode(Wire.self, try await calls.body(.get, ["rpc", "cli-status"]))
        return CliStatus(
            agents: wire.agents.map {
                CliStatus.Agent(name: $0.name, found: $0.found, path: $0.path, source: $0.source, version: $0.version, installHint: $0.installHint)
            },
            serverVersion: wire.serverVersion, latestRelease: wire.latestRelease, updateAvailable: wire.updateAvailable
        )
    }

    func submitFeedback(category: FeedbackCategory, message: String) async throws {
        try await feedback.send(category: category, message: message)
    }

    /// `CliStatusResponse`.
    private struct Wire: Decodable {
        struct Agent: Decodable {
            let name: String
            let found: Bool
            let path: String?
            let source: String?
            let version: String?
            let installHint: String

            enum CodingKeys: String, CodingKey { case name, found, path, source, version, installHint = "install_hint" }
        }

        let agents: [Agent]
        let serverVersion: String
        let latestRelease: String?
        let updateAvailable: Bool

        enum CodingKeys: String, CodingKey {
            case agents, serverVersion = "server_version", latestRelease = "latest_release", updateAvailable = "update_available"
        }
    }
}
