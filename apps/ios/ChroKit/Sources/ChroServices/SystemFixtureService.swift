import ChroDomain
import Foundation

/// SystemService with the mock's captured Agent status. Feedback is kept in
/// memory and never leaves the phone.
final class SystemFixtureService: SystemService, @unchecked Sendable {
    private let lock = NSLock()
    private var sent: [(FeedbackCategory, String)] = []
    private var probes = 0

    private let agents: AgentsFixture

    /// Every scenario shares the captured CLI status.
    init(scenario: FixtureScenario, agents: AgentsFixture = .captured) { self.agents = agents }

    /// The captured status; probes after the first find the next release published.
    func cliStatus() async throws -> CliStatus {
        try await Task.sleep(for: agents == .probing ? .seconds(3600) : .milliseconds(300))
        if agents == .unreadable { throw AgentsFixture.unreadableError }
        let probe = lock.withLock { () -> Int in
            probes += 1
            return probes
        }
        var status = probe == 1 ? Self.captured : Self.afterRelease
        if agents == .missing { status.agents[2] = Self.missingPi }
        return status
    }

    func submitFeedback(category: FeedbackCategory, message: String) async throws {
        try await Task.sleep(for: .milliseconds(500))
        lock.withLock { sent.append((category, message)) }
    }

    /// GET /rpc/cli-status as the Agent status menu showed it.
    static let captured = CliStatus(
        agents: [
            CliStatus.Agent(name: "claude", found: true, path: "/Users/me/.local/bin/claude", source: "~/.local/bin/claude",
                            version: "2.1.323 (Claude Code)", installHint: ""),
            CliStatus.Agent(name: "codex", found: true, path: "/opt/homebrew/bin/codex", source: "/opt/homebrew/bin/codex",
                            version: "codex-cli 0.162.1", installHint: ""),
            CliStatus.Agent(name: "pi", found: true, path: "/opt/homebrew/bin/pi", source: "/opt/homebrew/bin/pi",
                            version: "0.81.1", installHint: ""),
        ],
        serverVersion: "0.1.57", latestRelease: "v0.1.57", updateAvailable: false
    )

    /// pi as the server reports it on a machine without it (cli_manifest.rs).
    static let missingPi = CliStatus.Agent(
        name: "pi", found: false, path: nil, source: nil, version: nil,
        installHint: "Install pi: `npm install -g @earendil-works/pi-coding-agent`, then run `pi` in a terminal and sign in with `/login`."
    )

    /// The same desktop once v0.1.58 is out.
    static var afterRelease: CliStatus {
        var status = captured
        status.latestRelease = "v0.1.58"
        status.updateAvailable = true
        return status
    }
}
