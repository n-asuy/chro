import ChroDomain
import Foundation
import Testing
@testable import ChroLink
@testable import ChroLinkTesting
@testable import ChroServices

/// Path references of a conversation: which name something the phone can open.
@MainActor
@Suite(.timeLimit(.minutes(1)))
struct PathLinkResolverTests {
    nonisolated static let session = FakeDesktop.panelSession
    static let project = FakeDesktop.panelProject
    static let scope = PathLinkScope(projectID: project, sessionID: session)
    let desktop = FakeDesktop()
    let clock = ManualClock()

    private func resolver(worktree: String? = "/wt/aaaa") async throws -> PathLinkResolver {
        let (_, calls) = try await desktop.panelPhone()
        if let worktree { desktop.runs(Self.session, [FakeDesktop.run("run-1", createdAt: FakeDesktop.createdAt, container: worktree)]) }
        return PathLinkResolver(files: FilesLiveService(calls: calls), clock: clock)
    }

    private func probes(_ results: [[String: Any]]) {
        desktop.reply("POST /rpc/tasks/\(Self.session)/probe-paths", ["results": results])
    }

    private static func hit(_ path: String, line: Int? = nil) -> [String: Any] {
        var result: [String: Any] = ["exists": true, "kind": "file", "absolute_path": path]
        if let line { result["line"] = line }
        return result
    }

    @Test func hitsOpenInTheWorktreeThenTheProject() async throws {
        let resolver = try await resolver()
        probes([Self.hit("/wt/aaaa/src/a.ts", line: 3), Self.hit("/Users/me/inventory-service/docs/b.md"), Self.hit("/etc/hosts.txt"), ["exists": false]])
        await resolver.resolve(["src/a.ts:3", "docs/b.md", "/etc/hosts.txt", "nope.ts"], in: Self.scope)
        #expect(resolver.resolution(of: "src/a.ts:3", in: Self.scope)
            == .found(PathLinkTarget(projectID: Self.project, sessionID: Self.session, path: "src/a.ts", line: 3, isDirectory: false)))
        #expect(resolver.resolution(of: " docs/b.md ", in: Self.scope)
            == .found(PathLinkTarget(projectID: Self.project, sessionID: nil, path: "docs/b.md", line: nil, isDirectory: false)))
        #expect(resolver.resolution(of: "/etc/hosts.txt", in: Self.scope) == .missing, "outside every checkout the phone may read")
        #expect(resolver.resolution(of: "nope.ts", in: Self.scope) == .missing)
    }

    @Test func textThatCannotBeAPathIsAMissWithoutAsking() async throws {
        let resolver = try await resolver()
        await resolver.resolve(["useState", "npm run build --watch now please", "https://a.com/b"], in: Self.scope)
        #expect(resolver.resolution(of: "useState", in: Self.scope) == .missing)
        #expect(desktop.requests("POST", "/rpc/tasks/\(Self.session)/probe-paths").isEmpty)
    }

    /// The server answers 503 while it restarts, and the checkouts' places may be what could not be read.
    @Test func aProbeThatCouldNotBeMadeIsRetried() async throws {
        let resolver = try await resolver()
        desktop.edit { $0.failures["/rpc/tasks/\(Self.session)/probe-paths"] = (503, "restarting") }
        let resolving = Task { await resolver.resolve(["src/a.ts"], in: Self.scope) }
        try await clock.waitForSleep(.seconds(1))
        #expect(resolver.resolution(of: "src/a.ts", in: Self.scope) == .unknown)
        desktop.edit { $0.failures = ["/rpc/tasks/\(Self.session)/runs": (503, "restarting")] }
        probes([Self.hit("/wt/aaaa/src/a.ts")])
        clock.advance(by: .seconds(1))
        try await clock.waitForSleep(.seconds(2))
        #expect(resolver.resolution(of: "src/a.ts", in: Self.scope) == .unknown, "an unknown worktree is not a miss either")
        desktop.edit { $0.failures = [:] }
        clock.advance(by: .seconds(2))
        await resolving.value
        guard case .found = resolver.resolution(of: "src/a.ts", in: Self.scope) else { Issue.record("not found"); return }
    }

    @Test func aSessionWithoutARunReadsTheProject() async throws {
        let resolver = try await resolver(worktree: nil)
        desktop.runs(Self.session, [])
        probes([Self.hit("/Users/me/inventory-service/a.md")])
        await resolver.resolve(["a.md"], in: Self.scope)
        guard case .found(let target) = resolver.resolution(of: "a.md", in: Self.scope) else { Issue.record("not found"); return }
        #expect(target.sessionID == nil)
    }

    /// The server refuses a probe of more than 256 paths.
    @Test func manyPathsGoInSeveralRequests() async throws {
        let resolver = try await resolver()
        probes(Array(repeating: ["exists": false], count: 256))
        let resolving = Task { await resolver.resolve((0..<300).map { "src/f\($0).ts" }, in: Self.scope) }
        try await eventually("two requests") { [desktop] in desktop.requests("POST", "/rpc/tasks/\(Self.session)/probe-paths").count == 2 }
        let counts = desktop.requests("POST", "/rpc/tasks/\(Self.session)/probe-paths").map { (($0.bodyObject as? [String: [String]])?["paths"] ?? []).count }
        #expect(counts == [256, 44])
        resolving.cancel()
    }

    @Test func aCheckoutUnderPrivateIsTheSameFolder() {
        let miss = PathProbeResult(exists: true, kind: .file, absolutePath: "/private/var/folders/x/wt/a.png")
        #expect(miss.relative(toAnyOf: ["/var/folders/x/wt"]) == .init(rootIndex: 0, path: "a.png"))
        #expect(PathProbeResult(exists: true, kind: .file, absolutePath: "/tmp/wt/a.png").relative(toAnyOf: ["/private/tmp/wt"]) == .init(rootIndex: 0, path: "a.png"))
        #expect(PathProbeResult(exists: true, kind: .file, absolutePath: "/private/x/a.png").relative(toAnyOf: ["/x"]) == nil, "only the system's own links")
    }
}
