import ChroAPI
import ChroDomain
import Foundation
import Testing
@testable import ChroLink
@testable import ChroLinkTesting
@testable import ChroServices

/// Wire regressions for the canonical server's retained phone contract.
@Suite(.timeLimit(.minutes(1)))
struct CanonicalCompatibilityTests {
    @Test(arguments: [AgentKind.gemini, .grok, AgentKind(rawValue: "FUTURE_AGENT")])
    func agentsSurviveProfilesSessionsAndRequests(_ agent: AgentKind) async throws {
        let desktop = FakeDesktop()
        desktop.edit { $0.profile = ["executor": agent.rawValue, "model": "custom-model"] }
        let (phone, calls) = try await desktop.panelPhone()
        try await desktop.upsertTask(FakeDesktop.task(FakeDesktop.panelSession, project: FakeDesktop.panelProject, executor: agent.rawValue))
        try await eventually("session keeps its executor") { phone.workspace.sessionList.value.first?.agent == agent }
        let settings = SettingsLiveService(calls: calls)
        #expect(try await settings.defaultAgent() == agent)
        #expect(try await phone.workspace.defaultRuntime().agent == agent)
        try await phone.workspace.setDefaultAgent(agent)
        #expect(desktop.profile["executor"] as? String == agent.rawValue)
        let profile = try await phone.workspace.executorProfile(RuntimeChoice(agent: agent, model: "custom-model"))
        #expect(profile.executor == agent.rawValue)
        #expect(profile.model == "custom-model")
        let label = #"{"executor":"\#(agent.rawValue)","model":"custom-model"}"#
        #expect(ConversationWire.runtime(label, models: [])?.agent == agent)
        let encoded = try JSONEncoder().encode(agent)
        #expect(try JSONDecoder().decode(AgentKind.self, from: encoded) == agent)
        #expect(try JSONDecoder().decode(String.self, from: encoded) == agent.rawValue)
        #expect(!agent.runsInCloud)
        #expect(!ExecutionLocation.cloud.isOffered(to: agent))
    }

    @Test func newAgentInstallReportsAndOlderReportsBothDecode() async throws {
        let desktop = FakeDesktop()
        let installed: [String: Any] = ["installed": true, "detected_version": "1.2.3"]
        desktop.edit {
            $0.installStatus = ["claude_code": installed, "codex": installed, "pi": installed, "git": installed,
                                "gemini": installed, "grok": installed]
        }
        let (phone, _) = try await desktop.panelPhone()
        let status = try await phone.workspace.installStatus()
        #expect(status.agent(.gemini) == .installed(version: "1.2.3"))
        #expect(status.agent(.grok) == .installed(version: "1.2.3"))
        desktop.edit { $0.installStatus.removeValue(forKey: "gemini"); $0.installStatus.removeValue(forKey: "grok") }
        let older = try await phone.workspace.installStatus()
        #expect(older.agent(.gemini) == .notInstalled)
        #expect(older.agent(.grok) == .notInstalled)
        #expect(AgentCliText.agent(forManifestName: "gemini") == .gemini)
        #expect(AgentCliText.agent(forManifestName: "grok") == .grok)
        #expect(RuntimeChoice(agent: .gemini).efforts(in: []).isEmpty)
        #expect(RuntimeChoice(agent: .grok).efforts(in: []) == [.low, .medium, .high, .xhigh])
    }

    @Test(arguments: [
        #"{"appearance":{"theme":"system","accent":null,"retained_setting":42}}"#,
        #"{"appearance":{"theme":"system","retained_setting":42}}"#,
    ])
    func nullableAndAbsentAccentsRemainReadable(_ answer: String) async throws {
        let desktop = FakeDesktop()
        desktop.edit { $0.replies["GET /rpc/preferences/appearance"] = .json(status: 200, answer) }
        desktop.reply("PUT /rpc/preferences/appearance", ["appearance": ["theme": "dark", "accent": "#00aaff", "retained_setting": 42]])
        let (_, calls) = try await desktop.panelPhone()
        let settings = SettingsLiveService(calls: calls)
        #expect(try await settings.accent() == nil)
        #expect(try await settings.saveAccent("#0af") == "#00aaff")
        #expect(desktop.requests("PUT", "/rpc/preferences/appearance").last?.bodyObject as? [String: String] == ["accent": "#0af"])
        desktop.reply("PUT /rpc/preferences/appearance", ["appearance": ["theme": "dark", "accent": NSNull(), "retained_setting": 42]])
        #expect(try await settings.saveAccent(nil) == nil)
        #expect((desktop.requests("PUT", "/rpc/preferences/appearance").last?.bodyObject as? [String: Any])?["accent"] is NSNull)
    }

    @Test(arguments: [nil, "", "  ", "List project files"] as [String?])
    func optionalCommandDescriptionsRenderWithoutLosingCommandOrOutput(_ description: String?) throws {
        var action: [String: JSONValue] = ["action": .string("command_run"), "command": .string("ls -la"),
            "result": .object(["output": .string("README.md"), "exit_status": .object(["type": .string("exit_code"), "code": .number(0)])])]
        action["description"] = description.map(JSONValue.string) ?? .null
        let type = JSONValue.object(["tool_name": .string("Bash"), "action_type": .object(action), "status": .object(["status": .string("success")])])
        let tool = try #require(ConversationWire.toolUse(type, content: "ls -la"))
        let row = ToolRow(tool)
        let expected = description == "List project files" ? "List project files" : "$ ls -la"
        #expect(row.summary == expected)
        #expect(ConversationLayout.stepSummary(.toolUse(tool)) == expected)
        #expect(row.detail == .command([.init(title: "Command", body: .code("ls -la")),
                                       .init(title: "Output", body: .code("README.md")),
                                       .init(title: "Status", body: .note("Exit Code 0"))]))
        // Older hosts omit the key entirely.
        action.removeValue(forKey: "description")
        let legacy = try #require(ConversationWire.toolUse(.object(["tool_name": .string("Bash"), "action_type": .object(action)]), content: "ls -la"))
        #expect(ToolRow(legacy).summary == "$ ls -la")
    }
}
