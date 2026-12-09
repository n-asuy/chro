import ChroDomain
import SwiftUI

@main
struct ChroMobileApp: App {
    @State private var app: AppModel
    @State private var dictation: Dictation
    private let launch: LaunchOptions

    init() {
        Typography.registerFonts()
        let launch = LaunchOptions.current
        self.launch = launch
        let app = AppModel(services: AppServices.make(launch))
        app.sheets.motionScale = launch.motionScale
        _app = State(initialValue: app)
        _dictation = State(initialValue: AppServices.dictation(launch))
    }

    var body: some Scene {
        WindowGroup {
            RootView(app: app, external: ExternalScreens(session: SessionScreen.screen).installingPanels(PanelServiceFactory.make(launch)), launch: launch)
                .environment(dictation)
                // What the phone can dictate, before a composer or Settings asks.
                .task { await dictation.load() }
        }
    }
}
