import ChroDomain
import ChroServices

/// What Settings > Beta features shows: the desktop's cloud sign-in, and the
/// features the desktop offers with this phone's switches.
@MainActor
struct BetaFeaturesModel {
    /// A feature with user-facing wording. This list, not the flag registry,
    /// decides what appears: a flag for half-built work stays invisible.
    struct Feature: Identifiable {
        let flag: FeatureFlag
        let title: String
        let description: String
        var id: FeatureFlag { flag }
    }

    /// The desktop's list without the edge toolbar, which is a desktop window.
    static let features = [
        Feature(flag: .sessionReferencesPopover, title: "Task references",
                description: "Show which tasks a session uses, and which reference it, from the composer."),
    ]

    let cloud: CloudAccess
    let flags: FeatureFlags

    var offered: [Feature] { Self.features.filter { flags.isOffered($0.flag) } }
    func isOn(_ feature: Feature) -> Bool { flags.isEnabled(feature.flag) }
    func set(_ feature: Feature, _ on: Bool) { flags.setEnabled(feature.flag, on) }

    var row: CloudSignInRow { cloud.signInRow }
    func retry() { Task { await cloud.refresh() } }
    func signIn() { Task { await cloud.signIn() } }
    func cancelSignIn() { Task { await cloud.cancel() } }
    func signOut() { Task { await cloud.signOut() } }
    func setSignedIn(_ on: Bool) { on ? signIn() : signOut() }
}
