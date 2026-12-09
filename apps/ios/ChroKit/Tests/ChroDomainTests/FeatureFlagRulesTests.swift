import ChroDomain
import Testing

/// selectFlag and setBetaEnabled of lib/feature-flags-store.ts.
struct FeatureFlagRulesTests {
    @Test func aFlagNotOfferedIsOff() {
        var flags = FeatureFlagState()
        #expect(!flags.isOffered(.sessionReferencesPopover))
        #expect(!flags.isEnabled(.sessionReferencesPopover))
        flags.setEnabled(.sessionReferencesPopover, true)
        #expect(!flags.isEnabled(.sessionReferencesPopover), "a switch never turns on what the host withdrew")
    }

    @Test func anOptOutFeatureIsOnUntilSwitchedOff() {
        var flags = FeatureFlagState(resolved: ["session_references_popover": true])
        #expect(flags.isOffered(.sessionReferencesPopover))
        #expect(flags.isEnabled(.sessionReferencesPopover))
        flags.setEnabled(.sessionReferencesPopover, false)
        #expect(!flags.isEnabled(.sessionReferencesPopover))
        #expect(flags.optedOut == ["session_references_popover"])
        flags.setEnabled(.sessionReferencesPopover, true)
        #expect(flags.isEnabled(.sessionReferencesPopover))
        #expect(flags.optedOut.isEmpty && flags.optedIn.isEmpty)
    }

    /// Cloud is offered locally (Access authorizes its use) and is off until opted in.
    @Test func cloudNeedsNoOfferButIsOptIn() {
        var flags = FeatureFlagState()
        #expect(!flags.isEnabled(.cloudSessions))
        flags.setEnabled(.cloudSessions, true)
        #expect(flags.isEnabled(.cloudSessions))
        #expect(flags.optedIn == ["cloud_sessions"])
        flags.setEnabled(.cloudSessions, false)
        #expect(!flags.isEnabled(.cloudSessions))
    }

    /// The registry's values sit on the compiled-in defaults.
    @Test func theRegistryOverlaysTheDefaults() {
        var flags = FeatureFlagState(resolved: ["session_references_popover": true])
        flags.adopt(registry: ["edge_toolbar": true])
        #expect(!flags.isOffered(.sessionReferencesPopover))
        flags.adopt(registry: ["session_references_popover": true])
        #expect(flags.isOffered(.sessionReferencesPopover))
    }
}
