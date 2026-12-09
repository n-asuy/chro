import ChroDomain
import ChroLink
import Foundation
import Observation

/// The paired desktop's flag registry, by flag key.
public protocol FlagsService: Sendable {
    func flagRegistry() async throws -> [String: Bool]
}

extension LiveWorkspace: FlagsService {
    private struct Registry: Decodable {
        struct Flag: Decodable {
            let key: String
            let enabled: Bool
        }

        let flags: [Flag]
    }

    /// `GET /rpc/flags/registry` (lib/flags-client.ts).
    public func flagRegistry() async throws -> [String: Bool] {
        let registry = try await json(Registry.self, RawRequest(path: "/rpc/flags/registry"))
        return Dictionary(registry.flags.map { ($0.key, $0.enabled) }, uniquingKeysWith: { $1 })
    }
}

/// lib/feature-flags-store.ts: what the desktop offers, and this phone's
/// switches, which stay on the phone as the desktop's stay on its machine.
@MainActor @Observable
public final class FeatureFlags {
    static let optOutsKey = "chro:beta-features-off"
    static let optInsKey = "chro:beta-features-on"

    private let service: any FlagsService
    private let defaults: UserDefaults
    private var state: FeatureFlagState
    /// The active host's registry has been read.
    public private(set) var isLoaded = false

    public init(service: any FlagsService, defaults: UserDefaults = .standard) {
        self.service = service
        self.defaults = defaults
        state = FeatureFlagState(optedOut: Set(defaults.stringArray(forKey: Self.optOutsKey) ?? []),
                                 optedIn: Set(defaults.stringArray(forKey: Self.optInsKey) ?? []))
    }

    /// Reads the registry; a host that does not answer leaves the flags as they are.
    public func load() async {
        guard let registry = try? await service.flagRegistry() else { return }
        state.adopt(registry: registry)
        isLoaded = true
    }

    /// Another host: back to the defaults until its registry is read.
    public func reset() {
        state.adopt(registry: [:])
        isLoaded = false
    }

    public func isOffered(_ flag: FeatureFlag) -> Bool { state.isOffered(flag) }
    public func isEnabled(_ flag: FeatureFlag) -> Bool { state.isEnabled(flag) }

    public func setEnabled(_ flag: FeatureFlag, _ on: Bool) {
        state.setEnabled(flag, on)
        defaults.set(state.optedOut.sorted(), forKey: Self.optOutsKey)
        defaults.set(state.optedIn.sorted(), forKey: Self.optInsKey)
    }
}
