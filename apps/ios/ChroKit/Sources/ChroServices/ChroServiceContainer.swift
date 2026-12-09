import Foundation

/// Bundles the services the screens use. `fixture` runs the app on the mock's
/// captured data; the transport supplies the live bundle.
public struct ChroServiceContainer: Sendable {
    public var sessions: any SessionsService
    public var projects: any ProjectsService
    public var uiState: any UIStateService
    public var composer: any ComposerService
    public var onboarding: any OnboardingService
    public var pairing: any PairingService
    public var conversation: any ConversationService
    public var cloud: any CloudService
    public var flags: any FlagsService
    public var automations: any AutomationsService

    public init(sessions: any SessionsService, projects: any ProjectsService, uiState: any UIStateService,
                composer: any ComposerService, onboarding: any OnboardingService, pairing: any PairingService,
                conversation: any ConversationService, cloud: any CloudService, flags: any FlagsService,
                automations: any AutomationsService) {
        self.sessions = sessions
        self.projects = projects
        self.uiState = uiState
        self.composer = composer
        self.onboarding = onboarding
        self.pairing = pairing
        self.conversation = conversation
        self.cloud = cloud
        self.flags = flags
        self.automations = automations
    }

    /// - Parameters:
    ///   - cloud: the fixture desktop's cloud sign-in.
    ///   - cloudResults: what its sessions have waiting from Cloud.
    ///   - losingAnswers: changes to sessions take effect, then their answer is lost.
    ///   - deleteRefusal: the desktop refuses every session delete with this message.
    ///   - planRefusal: no delete plan can be read, with this message.
    ///   - history: how conversations load, where it is not at once.
    public static func fixture(_ scenario: FixtureScenario = .standard, replyPace: Duration? = nil, cloud: CloudFixtureState = .signedOut,
                               cloudResults: CloudResultFixture? = nil, losingAnswers: Bool = false, deleteDelay: Duration = .zero, deleteRefusal: String? = nil,
                               planRefusal: String? = nil, history: FixtureHistory? = nil) -> ChroServiceContainer {
        let workspace = FixtureWorkspace(scenario: scenario, replyPace: replyPace, deleteDelay: deleteDelay, deleteRefusal: deleteRefusal,
                                         planRefusal: planRefusal, history: history)
        return ChroServiceContainer(sessions: losingAnswers ? LostAnswerSessions(base: workspace) : workspace, projects: workspace, uiState: workspace,
                                    composer: workspace, onboarding: workspace, pairing: workspace, conversation: workspace,
                                    cloud: CloudFixtureService(cloud, results: cloudResults), flags: FlagsFixtureService(),
                                    automations: losingAnswers ? LostAnswerAutomations(base: workspace) : workspace)
    }
}
