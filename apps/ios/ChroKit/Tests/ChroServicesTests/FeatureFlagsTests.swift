import ChroDomain
import Foundation
import Testing
@testable import ChroServices

private final class StubFlags: FlagsService, @unchecked Sendable {
    var answer: Result<[String: Bool], ServiceError> = .success([:])
    func flagRegistry() async throws -> [String: Bool] { try answer.get() }
}

/// The flag store: the host's registry, and this phone's switches.
@MainActor
struct FeatureFlagsTests {
    private let service = StubFlags()
    private let defaults = UserDefaults(suiteName: "chro.flags.\(UUID().uuidString)")!

    @Test func loadingAdoptsTheRegistry() async {
        let flags = FeatureFlags(service: service, defaults: defaults)
        #expect(!flags.isLoaded)
        service.answer = .success(["session_references_popover": true])
        await flags.load()
        #expect(flags.isLoaded)
        #expect(flags.isEnabled(.sessionReferencesPopover))
    }

    @Test func anUnreachableRegistryKeepsWhatIsKnown() async {
        let flags = FeatureFlags(service: service, defaults: defaults)
        service.answer = .failure(.unavailable("offline"))
        await flags.load()
        #expect(!flags.isLoaded)
        #expect(!flags.isOffered(.sessionReferencesPopover))
    }

    @Test func anotherHostStartsFromTheDefaults() async {
        let flags = FeatureFlags(service: service, defaults: defaults)
        service.answer = .success(["session_references_popover": true])
        await flags.load()
        flags.reset()
        #expect(!flags.isLoaded)
        #expect(!flags.isOffered(.sessionReferencesPopover))
    }

    /// The switches are this phone's, as the desktop keeps them per machine.
    @Test func switchesSurviveARelaunchOnThisPhone() async {
        service.answer = .success(["session_references_popover": true])
        let flags = FeatureFlags(service: service, defaults: defaults)
        await flags.load()
        flags.setEnabled(.sessionReferencesPopover, false)
        flags.setEnabled(.cloudSessions, true)
        #expect(defaults.stringArray(forKey: "chro:beta-features-off") == ["session_references_popover"])
        #expect(defaults.stringArray(forKey: "chro:beta-features-on") == ["cloud_sessions"])

        let relaunched = FeatureFlags(service: service, defaults: defaults)
        await relaunched.load()
        #expect(!relaunched.isEnabled(.sessionReferencesPopover))
        #expect(relaunched.isOffered(.sessionReferencesPopover))
        #expect(relaunched.isEnabled(.cloudSessions))
    }
}
