//! Launch arguments for simulator checks and screenshot comparison:
//!
//!     -ChroScreen host-list|host-menu|session   (open on that screen)
//!     -ChroScreen list|inbox|automations|palette   (that root tab; `palette` is Search)
//!     -ChroScreen home|new-session-model|onboarding-agent|new-chat|workspace-picker
//!     -ChroFocus <session id>           (the session last opened from the list; the session `session` opens)
//!     -ChroScreen settings|agent-status|feedback|release-notes
//!                                       (that screen, once the active desktop connects)
//!     -ChroSettingsPane <pane>          (Settings opens on that pane: general, appearance,
//!                                        workspace, editor, notifications, mcp, agents)
//!     -ChroScreen dock-files|dock-search|source-control|diff|file|gallery|skills
//!     -ChroProject <project id>         (the project the dock and panel screens open on)
//!     -ChroPath <path>                  (the file `file` opens, the file `diff` scrolls to)
//!     (the dock and panel screens read the `-ChroFocus` session; without it, the main checkout)
//!     -ChroPair <chro://pair?code=...>  (pair with that code at launch, without a tap)
//!     -ChroMotionScale <n>              (sheets and screens move n times slower)
//!     -ChroAudioInput <path>            (dictation hears this audio file, then silence, instead of the microphone)
//!     -ChroDictationPermission microphone|speech-recognition (that permission reads as off)
//!     -ChroRecognizeOnServer            (dictation always uses Apple's speech service)
//!     -ChroCamera undetermined|granted|denied|unavailable (the camera permission reads as this;
//!                                        GPUI app only: the simulator has no camera to ask for)
//!     -ChroBridgeCheck web|diagram|artifact|photos|dictation|notification (a sheet drives that UIKit
//!                                        bridge; GPUI app only, see bridge/check.rs)
//!     -ChroAutomation run-now|pause|resume (once the list knows the `-ChroFocus` session's
//!                                        automation, that action as its menu does it, without a
//!                                        tap; GPUI app only)
//!     -ChroDraft <text>                 (the first composer shown holds this text; GPUI app only)
//!     -ChroAttach <image path>          (and this PNG or JPEG as a picked photo; repeatable;
//!                                        GPUI app only: the simulator has no tap to pick one)

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    /// The paired desktops, with no desktop active.
    HostList,
    /// The host list with the first desktop's menu open.
    HostMenu,
    /// The session list (the default once a desktop is connected).
    List,
    /// The Inbox tab (questions waiting and unread results).
    Inbox,
    /// The Automations tab.
    Automations,
    /// The Search tab.
    Palette,
    /// The first open project's Home.
    Home,
    /// New session of the first open project with the model sheet open.
    NewSessionModel,
    /// Onboarding at its agent step, whatever the desktop's flag says.
    OnboardingAgent,
    /// New session in the scratch Chats project.
    NewChat,
    /// "Select workspace" over the list.
    WorkspacePicker,
    /// Settings (on `-ChroSettingsPane` when given).
    Settings,
    AgentStatus,
    Feedback,
    ReleaseNotes,
    /// The focused session's conversation.
    Session,
    /// The dock on Files, Search files or Source Control.
    DockFiles,
    DockSearch,
    SourceControl,
    /// A session's diff, a file, the gallery or the skills.
    Diff,
    File,
    Gallery,
    Skills,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct LaunchOptions {
    pub screen: Option<Screen>,
    pub pair: Option<String>,
    pub motion_scale: Option<f32>,
    /// What dictation hears instead of the microphone.
    pub audio_input: Option<std::path::PathBuf>,
    /// A dictation permission that reads as off.
    pub denied_dictation_permission: Option<crate::bridge::dictation::DictationPermission>,
    pub recognizes_on_server: bool,
    /// The camera permission the pairing screen reads, instead of the device's.
    pub camera: Option<crate::bridge::camera::CameraPermission>,
    /// A sheet that drives one UIKit bridge.
    pub bridge_check: Option<crate::bridge::check::BridgeCheck>,
    pub focused_session_id: Option<String>,
    /// `-ChroSettingsPane`: the pane Settings opens on.
    pub settings_pane: Option<crate::services::settings::SettingsPane>,
    /// The project and path the right dock's screens open on.
    pub project: Option<String>,
    pub path: Option<String>,
    /// `-ChroAutomation`: an action on the focused session's automation.
    pub automation_action: Option<crate::services::automations::AutomationAction>,
    /// `-ChroFind`: the session screen opens its find bar on this query.
    pub find: Option<String>,
    /// `-ChroDraft`: the first composer shown holds this text.
    pub draft: Option<String>,
    /// `-ChroAttach`: images the first composer shown attaches as picked photos.
    pub attach: Vec<std::path::PathBuf>,
}

impl LaunchOptions {
    pub fn parse(args: impl IntoIterator<Item = String>) -> Self {
        let mut options = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-ChroScreen" => {
                    options.screen = match args.next().as_deref() {
                        Some("host-list") => Some(Screen::HostList),
                        Some("host-menu") => Some(Screen::HostMenu),
                        Some("list") => Some(Screen::List),
                        Some("inbox") => Some(Screen::Inbox),
                        Some("automations") => Some(Screen::Automations),
                        Some("palette") => Some(Screen::Palette),
                        Some("home") => Some(Screen::Home),
                        Some("new-session-model") => Some(Screen::NewSessionModel),
                        Some("onboarding-agent") => Some(Screen::OnboardingAgent),
                        Some("new-chat") => Some(Screen::NewChat),
                        Some("workspace-picker") => Some(Screen::WorkspacePicker),
                        Some("settings") => Some(Screen::Settings),
                        Some("agent-status") => Some(Screen::AgentStatus),
                        Some("feedback") => Some(Screen::Feedback),
                        Some("release-notes") => Some(Screen::ReleaseNotes),
                        Some("session") => Some(Screen::Session),
                        Some("dock-files") => Some(Screen::DockFiles),
                        Some("dock-search") => Some(Screen::DockSearch),
                        Some("source-control") => Some(Screen::SourceControl),
                        Some("diff") => Some(Screen::Diff),
                        Some("file") => Some(Screen::File),
                        Some("gallery") => Some(Screen::Gallery),
                        Some("skills") => Some(Screen::Skills),
                        _ => None,
                    }
                }
                "-ChroPair" => options.pair = args.next(),
                "-ChroFocus" => options.focused_session_id = args.next(),
                "-ChroSettingsPane" => {
                    options.settings_pane = args
                        .next()
                        .and_then(|id| crate::services::settings::SettingsPane::from_id(&id))
                }
                "-ChroProject" => options.project = args.next(),
                "-ChroPath" => options.path = args.next(),
                "-ChroFind" => options.find = args.next(),
                "-ChroDraft" => options.draft = args.next(),
                "-ChroAttach" => options.attach.extend(args.next().map(Into::into)),
                "-ChroMotionScale" => {
                    options.motion_scale = args
                        .next()
                        .and_then(|n| n.parse::<f32>().ok())
                        .filter(|n| *n >= 1.)
                }
                "-ChroAudioInput" => options.audio_input = args.next().map(Into::into),
                "-ChroDictationPermission" => {
                    use crate::bridge::dictation::DictationPermission;
                    options.denied_dictation_permission = match args.next().as_deref() {
                        Some("microphone") => Some(DictationPermission::Microphone),
                        Some("speech-recognition") => Some(DictationPermission::SpeechRecognition),
                        _ => None,
                    }
                }
                "-ChroRecognizeOnServer" => options.recognizes_on_server = true,
                "-ChroCamera" => {
                    options.camera = args
                        .next()
                        .and_then(|s| crate::bridge::camera::CameraPermission::parse(&s))
                }
                "-ChroBridgeCheck" => {
                    options.bridge_check = args
                        .next()
                        .and_then(|s| crate::bridge::check::BridgeCheck::parse(&s))
                }
                "-ChroAutomation" => {
                    options.automation_action = args
                        .next()
                        .and_then(|s| crate::services::automations::AutomationAction::parse(&s))
                }
                _ => {}
            }
        }
        options
    }

    pub fn current() -> Self {
        Self::parse(std::env::args().skip(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> LaunchOptions {
        LaunchOptions::parse(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn reads_an_automation_action() {
        use crate::services::automations::AutomationAction;
        let options = parse(&["-ChroAutomation", "run-now", "-ChroFocus", "s1"]);
        assert_eq!(options.automation_action, Some(AutomationAction::RunNow));
        assert_eq!(
            parse(&["-ChroAutomation", "resume"]).automation_action,
            Some(AutomationAction::Resume)
        );
        assert_eq!(parse(&["-ChroAutomation", "edit"]).automation_action, None);
    }

    #[test]
    fn a_draft_and_its_photos_go_to_the_first_composer() {
        let options = parse(&[
            "-ChroDraft",
            "Look at this",
            "-ChroAttach",
            "/tmp/a.png",
            "-ChroAttach",
            "/tmp/b.jpg",
        ]);
        assert_eq!(options.draft.as_deref(), Some("Look at this"));
        assert_eq!(
            options.attach,
            [
                std::path::PathBuf::from("/tmp/a.png"),
                std::path::PathBuf::from("/tmp/b.jpg")
            ]
        );
    }

    #[test]
    fn reads_the_argument_names() {
        let options = parse(&[
            "-ChroScreen",
            "host-menu",
            "-ChroMotionScale",
            "4",
            "-ChroPair",
            "chro://pair?code=x",
        ]);
        assert_eq!(options.screen, Some(Screen::HostMenu));
        assert_eq!(options.motion_scale, Some(4.));
        assert_eq!(options.pair.as_deref(), Some("chro://pair?code=x"));
        assert_eq!(
            parse(&["-ChroScreen", "nope", "-ChroMotionScale", "0.5"]),
            LaunchOptions::default()
        );
        let workspace = parse(&["-ChroScreen", "new-session-model", "-ChroFocus", "s1"]);
        assert_eq!(workspace.screen, Some(Screen::NewSessionModel));
        assert_eq!(workspace.focused_session_id.as_deref(), Some("s1"));
        let session = parse(&["-ChroScreen", "session", "-ChroFocus", "s1"]);
        assert_eq!(session.screen, Some(Screen::Session));
        assert_eq!(session.focused_session_id.as_deref(), Some("s1"));
    }

    #[test]
    fn reads_the_bridge_options() {
        use crate::bridge::{camera::CameraPermission, dictation::DictationPermission};
        let options = parse(&[
            "-ChroAudioInput",
            "/tmp/hello.wav",
            "-ChroDictationPermission",
            "speech-recognition",
            "-ChroRecognizeOnServer",
            "-ChroCamera",
            "denied",
            "-ChroBridgeCheck",
            "dictation",
        ]);
        assert_eq!(options.audio_input, Some("/tmp/hello.wav".into()));
        assert_eq!(
            options.denied_dictation_permission,
            Some(DictationPermission::SpeechRecognition)
        );
        assert!(options.recognizes_on_server);
        assert_eq!(options.camera, Some(CameraPermission::Denied));
        assert_eq!(
            options.bridge_check,
            Some(crate::bridge::check::BridgeCheck::Dictation)
        );
    }

    #[test]
    fn opens_the_settings_and_system_screens() {
        let options = parse(&["-ChroScreen", "settings", "-ChroSettingsPane", "agents"]);
        assert_eq!(options.screen, Some(Screen::Settings));
        assert_eq!(
            options.settings_pane,
            Some(crate::services::settings::SettingsPane::Agents)
        );
        for (name, screen) in [
            ("agent-status", Screen::AgentStatus),
            ("feedback", Screen::Feedback),
            ("release-notes", Screen::ReleaseNotes),
        ] {
            assert_eq!(parse(&["-ChroScreen", name]).screen, Some(screen));
        }
        assert_eq!(
            parse(&["-ChroSettingsPane", "developer"]).settings_pane,
            None
        );
    }

    #[test]
    fn reads_the_dock_screen_options() {
        let diff = parse(&[
            "-ChroScreen",
            "diff",
            "-ChroProject",
            "p",
            "-ChroFocus",
            "s",
            "-ChroPath",
            "src/a.ts",
        ]);
        assert_eq!(diff.screen, Some(Screen::Diff));
        assert_eq!(
            (
                diff.project.as_deref(),
                diff.focused_session_id.as_deref(),
                diff.path.as_deref()
            ),
            (Some("p"), Some("s"), Some("src/a.ts"))
        );
    }
}
