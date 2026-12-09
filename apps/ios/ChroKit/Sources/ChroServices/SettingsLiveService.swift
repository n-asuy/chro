import ChroAPI
import ChroDomain
import ChroLink
import Foundation

/// SettingsService over the paired desktop (lib/preferences-client.ts,
/// lib/mcp-config-client.ts, lib/executor-client.ts, the shared UI state).
final class SettingsLiveService: SettingsService, @unchecked Sendable {
    private let calls: PanelLiveCalls

    init(calls: PanelLiveCalls) { self.calls = calls }

    // MARK: Preferences

    static func fetchPreferences(_ calls: PanelLiveCalls) async throws -> SharedPreferences {
        try calls.decode(PreferencesEnvelope.self, try await calls.body(.get, ["rpc", "preferences"])).preferences.shared
    }

    func preferences() async throws -> SharedPreferences { try await Self.fetchPreferences(calls) }

    func savePreferences(_ preferences: SharedPreferences) async throws -> SharedPreferences {
        let body: [String: Any] = ["language": preferences.language.rawValue, "show_hidden_entries": preferences.showHiddenEntries]
        return try calls.decode(PreferencesEnvelope.self, try await calls.body(.put, ["rpc", "preferences"], body: body)).preferences.shared
    }

    func mergeTemplate() async throws -> String {
        try calls.decode(MergeWire.self, try await calls.body(.get, ["rpc", "preferences", "merge"])).mergeCommitTemplate
    }

    func saveMergeTemplate(_ stored: String?) async throws -> String {
        let body: [String: Any] = ["merge_commit_template": stored ?? NSNull()]
        return try calls.decode(MergeWire.self, try await calls.body(.put, ["rpc", "preferences", "merge"], body: body)).mergeCommitTemplate
    }

    func editorLineHeight() async throws -> Double {
        try calls.decode(EditorEnvelope.self, try await calls.body(.get, ["rpc", "preferences", "editor"])).editor.lineHeight
    }

    func saveEditorLineHeight(_ value: Double) async throws -> Double {
        try calls.decode(EditorEnvelope.self, try await calls.body(.put, ["rpc", "preferences", "editor"], body: ["line_height": value])).editor.lineHeight
    }

    func accent() async throws -> String? {
        try calls.decode(AppearanceEnvelope.self, try await calls.body(.get, ["rpc", "preferences", "appearance"])).appearance.accent
    }

    /// nil sends `accent: null`, which restores the default accent.
    func saveAccent(_ hex: String?) async throws -> String? {
        let body: [String: Any] = ["accent": hex ?? NSNull()]
        return try calls.decode(AppearanceEnvelope.self, try await calls.body(.put, ["rpc", "preferences", "appearance"], body: body)).appearance.accent
    }

    // MARK: Workspace

    /// Off unless the desktop stored it (the desktop's default).
    func nestDelegations() async throws -> Bool {
        let state = try await calls.workspace.fetchUIState()
        calls.workspace.replaceUIState(state)
        if case .bool(let on)? = state[SessionListPreferences.Key.nestDelegations] { return on }
        return false
    }

    func setNestDelegations(_ on: Bool) async throws {
        try await calls.workspace.writeUIState([SessionListPreferences.Key.nestDelegations: .bool(on)])
    }

    // MARK: Agents

    func defaultAgent() async throws -> AgentKind {
        let wire = try calls.decode(ProfileEnvelope.self, try await calls.body(.get, ["rpc", "executor", "profile"]))
        return AgentKind(rawValue: wire.profile.executor)
    }

    /// The shared profile write, so the session list's default agent follows.
    func setDefaultAgent(_ agent: AgentKind) async throws {
        try await calls.workspace.setDefaultAgent(agent)
    }

    private static let questionToolPath = ["rpc", "executor", "question-tool"]

    /// The status matters here, so the answer is read before it becomes a `ServiceError`.
    func questionTool() async throws -> QuestionToolSettings? {
        let response: RawResponse
        do {
            response = try await calls.workspace.link().send(RawRequest(path: RawRequest.path(Self.questionToolPath)))
        } catch let error as APIError {
            // Not on the server's list of routes for paired devices.
            if error.code.rawValue == "forbidden" { return nil }
            throw LiveWorkspace.serviceError(error, method: .get)
        }
        if response.status == 403 || response.status == 404 { return nil }
        guard response.isSuccess, case .json(_, let body) = response else {
            throw PanelLiveCalls.Failure.service.error(status: response.status, text: PanelLiveCalls.errorText(response))
        }
        return try calls.decode(QuestionToolWire.self, body).settings
    }

    func setQuestionTool(_ on: Bool, for agent: AgentKind) async throws -> QuestionToolSettings {
        do {
            let data = try await calls.body(.put, Self.questionToolPath, body: ["executor": agent.rawValue, "enabled": on])
            return try calls.decode(QuestionToolWire.self, data).settings
        } catch ServiceError.invalid(let text) {
            throw Self.rejection(text) ?? ServiceError.invalid(text)
        }
    }

    /// `{error: {code}}` of a refused change (executor-client.ts `parseLaunchArgsRejection`).
    private static func rejection(_ text: String) -> (any Error)? {
        struct Refusal: Decodable {
            struct Reason: Decodable { let code: String }
            let error: Reason
        }
        guard let refusal = try? JSONDecoder().decode(Refusal.self, from: Data(text.utf8)) else { return nil }
        return QuestionToolRejected(rawValue: refusal.error.code)
    }

    func mcpConfig(for agent: AgentKind) async throws -> McpConfigFile {
        let data = try await calls.body(.get, ["rpc", "mcp-config"], query: ["executor": agent.rawValue])
        let wire = try calls.decode(McpConfigWire.self, data)
        return McpConfigFile(configPath: wire.configPath, exists: wire.exists, shape: wire.mcpConfig.shape, servers: wire.mcpConfig.servers,
                             isToml: wire.mcpConfig.isTomlConfig ?? false, parseError: wire.parseError)
    }

    func saveMcpServers(_ servers: JSONValue, for agent: AgentKind) async throws -> McpConfigFile {
        let body = JSONValue.object(["servers": servers, "executor": .string(agent.rawValue)])
        let data = try await calls.body(.put, ["rpc", "mcp-config"], query: ["executor": agent.rawValue],
                                        body: try JSONSerialization.jsonObject(with: try JSONEncoder().encode(body)))
        let wire = try calls.decode(SavedMcpWire.self, data)
        return McpConfigFile(configPath: wire.configPath, exists: true, shape: wire.mcpConfig.shape, servers: wire.mcpConfig.servers,
                             isToml: wire.mcpConfig.isTomlConfig ?? false, parseError: nil)
    }

    /// pi has no MCP connection check on the desktop either.
    func mcpStatus(for agent: AgentKind) async throws -> McpStatus {
        guard McpStatus.isSupported(agent) else {
            throw ServiceError.invalid("Connection checks are not available for \(agent.displayName).")
        }
        let data = try await calls.body(.get, ["rpc", "executor", "mcp-status"], query: ["executor": agent.rawValue])
        let wire = try calls.decode(McpStatusWire.self, data)
        return McpStatus(ok: wire.ok, servers: wire.servers.map { McpStatus.Server(name: $0.name, command: $0.command, connected: $0.connected) },
                         message: wire.message ?? wire.error)
    }

    // MARK: Wire

    private struct PreferencesEnvelope: Decodable {
        struct Preferences: Decodable {
            let language: String
            let showHiddenEntries: Bool

            enum CodingKeys: String, CodingKey {
                case language, showHiddenEntries = "show_hidden_entries"
            }

            var shared: SharedPreferences {
                SharedPreferences(language: SharedPreferences.Language(rawValue: language) ?? .en,
                                  showHiddenEntries: showHiddenEntries)
            }
        }

        let preferences: Preferences
    }

    private struct MergeWire: Decodable {
        let mergeCommitTemplate: String
        enum CodingKeys: String, CodingKey { case mergeCommitTemplate = "merge_commit_template" }
    }

    private struct EditorEnvelope: Decodable {
        struct Editor: Decodable {
            let lineHeight: Double
            enum CodingKeys: String, CodingKey { case lineHeight = "line_height" }
        }

        let editor: Editor
    }

    private struct AppearanceEnvelope: Decodable {
        struct Appearance: Decodable { let accent: String? }
        let appearance: Appearance
    }

    private struct ProfileEnvelope: Decodable {
        struct Profile: Decodable { let executor: String }
        let profile: Profile
    }

    private struct QuestionToolWire: Decodable {
        let agents: [String]
        let disabled: [String]

        enum CodingKeys: String, CodingKey { case agents = "question_tool_agents", disabled = "question_tool_disabled" }

        var settings: QuestionToolSettings {
            QuestionToolSettings(agents: Set(agents.map(AgentKind.init(rawValue:)).filter { AgentKind.allCases.contains($0) }), disabled: Set(disabled.map(AgentKind.init(rawValue:)).filter { AgentKind.allCases.contains($0) }))
        }
    }

    /// The `mcp_config` object (`McpConfig`); decoded without key conversion so
    /// server names and Codex's `mcp_servers` keep their spelling.
    private struct McpConfigBody: Decodable {
        let servers: JSONValue
        let serversPath: [String]
        let template: JSONValue
        let isTomlConfig: Bool?

        enum CodingKeys: String, CodingKey {
            case servers, serversPath = "servers_path", template, isTomlConfig = "is_toml_config"
        }

        var shape: McpConfigShape { McpConfigShape(serversPath: serversPath, template: template) }
    }

    private struct McpConfigWire: Decodable {
        let configPath: String
        let exists: Bool
        let mcpConfig: McpConfigBody
        let parseError: String?

        enum CodingKeys: String, CodingKey {
            case configPath = "config_path", exists, mcpConfig = "mcp_config", parseError = "parse_error"
        }
    }

    private struct SavedMcpWire: Decodable {
        let configPath: String
        let mcpConfig: McpConfigBody

        enum CodingKeys: String, CodingKey { case configPath = "config_path", mcpConfig = "mcp_config" }
    }

    private struct McpStatusWire: Decodable {
        struct Server: Decodable { let name: String; let command: String; let connected: Bool }
        let ok: Bool
        let servers: [Server]
        let error: String?
        let message: String?
    }
}
