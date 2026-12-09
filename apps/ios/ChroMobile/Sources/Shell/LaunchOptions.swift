import ChroDiagrams
import ChroDomain
import ChroServices
import Foundation

/// Launch arguments for simulator checks and screenshot comparison:
///
///     -ChroFixture standard|replies|diagrams|automations|fresh-host|bare-host|unpaired
///     -ChroScreen list|palette|home|new-session-model|onboarding-agent|new-chat|session|session-conflict|continue-in|delete-session
///                 source-control|diff|file|gallery|skills|settings|conflict|file-editing|html-preview|
///                 release-notes|error-page|dock-files|dock-search|agent-status|feedback|
///                 workspace-picker|dock-reveal|host-list
///     -ChroFocus <session id>   (the session last opened from the list; the session the session screens open)
///     -ChroCloud signed-out|busy|signed-in|expiring|unavailable|unanswered|unreachable|cancelled|timed-out|not-allowed|failed
///                               (the fixture desktop's cloud sign-in)
///     -ChroCloudResult waiting|refusing (every session has a cloud result waiting for a choice; refusing turns every choice down)
///     -ChroLoseAnswers          (Source Control changes, settings saves and session changes take effect, then their answer is lost)
///     -ChroRefuseDeletes <why>  (the desktop refuses every session delete with this message)
///     -ChroUnreadablePlans <why> (no delete plan can be read, with this message)
///     -ChroAgents captured|missing|probing|unreadable|older-host|refusing   (what Settings > Agents finds)
///     -ChroMotionScale <n>      (sheet motion runs n times slower, so UI tests can sample it mid-flight)
///     -ChroReplyPace <ms>       (a sent turn is answered one step every <ms> and then ends, so UI tests can watch it work)
///     -ChroHistory unreadable|empty|paged|unsteady (how conversations load; without it they are there at once)
///     -ChroDiagramPace <ms>     (each diagram is drawn <ms> after the one before, so UI tests can watch them arrive)
///     -ChroAudioInput <path>    (dictation hears this audio file, then silence, instead of the microphone)
///     -ChroDictationPermission microphone|speech-recognition (that permission reads as off)
///     -ChroRecognizeOnServer    (dictation always uses Apple's speech service; the simulator has no on-device recognizer)
///     -chro:dictation-language <id> (the spoken language chosen in Settings, e.g. ja_JP)
///
/// Without `-ChroFixture` the app talks to the paired desktop; with it, the app
/// runs on the fixture services (the mock's captured data).
struct LaunchOptions {
    enum Screen: String {
        case list
        case palette
        case home
        case newSessionModel = "new-session-model"
        case onboardingAgent = "onboarding-agent"
        /// New session in the scratch Chats project.
        case newChat = "new-chat"
        /// The focused session's conversation.
        case session
        /// The focused session stopped on its captured rebase conflict.
        case sessionConflict = "session-conflict"
        /// The focused session's conversation with its delete confirmation over it.
        case deleteSession = "delete-session"
        /// A new session continued from the focused one.
        case continueIn = "continue-in"
        // Right dock and settings (mock slots 8-10, 15-17, 21-24).
        case sourceControl = "source-control"
        case diff
        case file
        case gallery
        case skills
        case settings
        case conflict
        case fileEditing = "file-editing"
        /// The main checkout's hand-made HTML report in the preview.
        case htmlPreview = "html-preview"
        case releaseNotes = "release-notes"
        case errorPage = "error-page"
        case dockFiles = "dock-files"
        case dockSearch = "dock-search"
        case agentStatus = "agent-status"
        case feedback
        /// Open another project > New workspace (mock slot 18).
        case workspacePicker = "workspace-picker"
        /// The dock's Files revealing `docs/skus` (DockContext.revealPath).
        case dockReveal = "dock-reveal"
        /// The paired desktops with none active (the list a refused host leads to).
        case hostList = "host-list"
    }

    var fixture: FixtureScenario
    var screen: Screen?
    var focusedSessionID: String?
    var motionScale: Double = 1
    var replyPace: Duration?
    var cloud = CloudFixtureState.signedOut
    var cloudResults: CloudResultFixture?
    var losingAnswers = false
    var deleteRefusal: String?
    var planRefusal: String?
    var history: FixtureHistory?
    /// What dictation hears instead of the microphone.
    var audioInput: URL?
    /// A dictation permission that reads as off.
    var deniedDictationPermission: DictationPermission?
    var recognizesOnServer = false

    static var current: LaunchOptions {
        let defaults = UserDefaults.standard
        return LaunchOptions(
            fixture: defaults.string(forKey: "ChroFixture").flatMap(FixtureScenario.init(rawValue:)) ?? .standard,
            screen: defaults.string(forKey: "ChroScreen").flatMap(Screen.init(rawValue:)),
            focusedSessionID: defaults.string(forKey: "ChroFocus"),
            motionScale: max(1, defaults.double(forKey: "ChroMotionScale")),
            replyPace: defaults.integer(forKey: "ChroReplyPace") > 0 ? .milliseconds(defaults.integer(forKey: "ChroReplyPace")) : nil,
            cloud: defaults.string(forKey: "ChroCloud").flatMap(CloudFixtureState.init(rawValue:)) ?? .signedOut,
            cloudResults: defaults.string(forKey: "ChroCloudResult").flatMap(CloudResultFixture.init(rawValue:)),
            losingAnswers: ProcessInfo.processInfo.arguments.contains("-ChroLoseAnswers"),
            deleteRefusal: defaults.string(forKey: "ChroRefuseDeletes"),
            planRefusal: defaults.string(forKey: "ChroUnreadablePlans"),
            history: defaults.string(forKey: "ChroHistory").flatMap(FixtureHistory.init(rawValue:)),
            audioInput: defaults.string(forKey: "ChroAudioInput").map { URL(fileURLWithPath: $0) },
            deniedDictationPermission: defaults.string(forKey: "ChroDictationPermission").flatMap { value in
                switch value {
                case "microphone": .microphone
                case "speech-recognition": .speechRecognition
                default: nil
                }
            },
            recognizesOnServer: ProcessInfo.processInfo.arguments.contains("-ChroRecognizeOnServer")
        )
    }
}

/// Where the app's services come from.
enum AppServices {
    /// Dictation on the phone's recognizer, hearing the microphone or `-ChroAudioInput`.
    @MainActor static func dictation(_ options: LaunchOptions) -> Dictation {
        let permissions: DictationPermissionSource = options.deniedDictationPermission.map(DeniedDictationPermission.init) ?? SystemDictationPermissions()
        return Dictation(engine: SystemSpeechEngine(inputFile: options.audioInput, permissions: permissions,
                                                    recognizer: SystemRecognizer(serviceOnly: options.recognizesOnServer)))
    }

    /// The one connection to the paired desktop, shared by the shell's services
    /// and the right dock's (`PanelServiceFactory`). Created on first use.
    static let liveWorkspace = LiveWorkspace()

    @MainActor static func make(_ options: LaunchOptions) -> ChroServiceContainer {
        guard ProcessInfo.processInfo.arguments.contains("-ChroFixture") else { return .live(liveWorkspace) }
        DiagramRenderer.shared.pace = .milliseconds(UserDefaults.standard.integer(forKey: "ChroDiagramPace"))
        return .fixture(options.fixture, replyPace: options.replyPace, cloud: options.cloud, cloudResults: options.cloudResults,
                        losingAnswers: options.losingAnswers,
                        deleteDelay: .milliseconds(1500), deleteRefusal: options.deleteRefusal, planRefusal: options.planRefusal, history: options.history)
    }
}
