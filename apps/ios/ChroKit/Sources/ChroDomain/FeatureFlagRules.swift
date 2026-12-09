import Foundation

/// The desktop's feature flags the phone has something to gate with
/// (lib/flags.generated.ts; the edge toolbar's is the desktop's own).
public enum FeatureFlag: String, CaseIterable, Sendable, Hashable {
    case cloudSessions = "cloud_sessions"
    case sessionReferencesPopover = "session_references_popover"

    /// The value until the host's registry says otherwise.
    public var isOnByDefault: Bool { false }

    /// Off until switched on; the others are on until switched off.
    public var isOptIn: Bool { self == .cloudSessions }
}

/// The flags of the paired desktop and this phone's switches
/// (lib/feature-flags-store.ts). The host decides whether a feature is
/// offered; the switch decides within that, so withdrawing a feature wins.
public struct FeatureFlagState: Equatable, Sendable {
    /// The compiled-in defaults, overlaid with the host's registry.
    public private(set) var resolved: [String: Bool] = [:]
    /// Opt-out features switched off on this phone.
    public private(set) var optedOut: Set<String>
    /// Opt-in features switched on on this phone.
    public private(set) var optedIn: Set<String>

    public init(resolved registry: [String: Bool] = [:], optedOut: Set<String> = [], optedIn: Set<String> = []) {
        self.optedOut = optedOut
        self.optedIn = optedIn
        adopt(registry: registry)
    }

    /// The host's values over the defaults; a flag it does not name is at its default.
    public mutating func adopt(registry: [String: Bool]) {
        let defaults = Dictionary(uniqueKeysWithValues: FeatureFlag.allCases.map { ($0.rawValue, $0.isOnByDefault) })
        resolved = defaults.merging(registry) { $1 }
    }

    public func isOffered(_ flag: FeatureFlag) -> Bool { resolved[flag.rawValue] ?? false }

    public func isEnabled(_ flag: FeatureFlag) -> Bool {
        // Cloud is offered locally; Access separately authorizes its use.
        guard flag == .cloudSessions || isOffered(flag) else { return false }
        return flag.isOptIn ? optedIn.contains(flag.rawValue) : !optedOut.contains(flag.rawValue)
    }

    public mutating func setEnabled(_ flag: FeatureFlag, _ on: Bool) {
        let key = flag.rawValue
        if flag.isOptIn {
            if on { optedIn.insert(key) } else { optedIn.remove(key) }
        } else {
            if on { optedOut.remove(key) } else { optedOut.insert(key) }
        }
    }
}
