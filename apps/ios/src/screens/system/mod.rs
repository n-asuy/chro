//! Settings and the system screens of the active desktop: what they need, and
//! the functions that open them.
pub mod agent_status;
pub mod feedback;
pub mod release_notes;
pub mod run_notifications;

use crate::screens::settings::{SettingsSession, SettingsSheet};
use crate::services::cloud::{CloudAccess, KeepFresh};
use crate::services::flags::FeatureFlags;
use crate::services::settings::SettingsPane;
use crate::services::Client;
use crate::shell::{Navigator, PanelRoute, Route, Shell};
use crate::store::Defaults;
use gpui::{AnyView, App, AppContext, Entity, WeakEntity, Window};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// Where the navigator is once the workspace has one: screens that open from
/// a sheet push onto it.
pub type NavigatorSlot = Rc<RefCell<Option<WeakEntity<Navigator>>>>;

/// What Settings and the system screens need of the active desktop. The app
/// builds one per active desktop; the session list hands it to the open
/// functions below.
#[derive(Clone)]
pub struct SystemContext {
    pub client: Client,
    pub shell: Shell,
    pub defaults: Arc<dyn Defaults>,
    pub flags: FeatureFlags,
    pub cloud: CloudAccess,
    pub navigator: NavigatorSlot,
}

impl SystemContext {
    /// The flags and the cloud sign-in of a newly active desktop, read now and
    /// kept fresh while the returned guard is held.
    pub fn new(client: Client, shell: Shell, defaults: Arc<dyn Defaults>) -> (Self, KeepFresh) {
        let flags = FeatureFlags::new(defaults.clone());
        let cloud = CloudAccess::new(client.clone(), flags.clone());
        let keep_fresh = cloud.keep_fresh();
        (
            Self {
                client,
                shell,
                defaults,
                flags,
                cloud,
                navigator: NavigatorSlot::default(),
            },
            keep_fresh,
        )
    }

    /// The context with the slot the app fills with its navigator.
    pub fn with_navigator(self, navigator: NavigatorSlot) -> Self {
        Self { navigator, ..self }
    }

    fn navigator(&self) -> Option<Entity<Navigator>> {
        self.navigator
            .borrow()
            .as_ref()
            .and_then(WeakEntity::upgrade)
    }

    fn present(&self, view: AnyView, tall: bool, cx: &mut App) {
        self.shell
            .sheets
            .update(cx, |sheets, cx| sheets.present(view, tall, cx));
    }
}

/// The gear: Settings as a tall sheet, on its pane list or on `pane`.
pub fn open_settings(
    context: &SystemContext,
    pane: Option<SettingsPane>,
    window: &mut Window,
    cx: &mut App,
) {
    let session = SettingsSession::new(context.clone(), cx);
    open_settings_with(session, pane, window, cx);
}

/// Settings again with the state it had (back from an option list).
pub(crate) fn open_settings_with(
    session: Entity<SettingsSession>,
    pane: Option<SettingsPane>,
    window: &mut Window,
    cx: &mut App,
) {
    let context = session.read(cx).context.clone();
    let view: AnyView = cx
        .new(|cx| SettingsSheet::new(session, pane, window, cx))
        .into();
    context.present(view, true, cx);
}

/// The privacy policy on the website. App Review asks for it inside the app,
/// before pairing too: the pairing screen and Settings link to it.
pub const PRIVACY_POLICY_URL: &str = "https://chro-ai.com/privacy";
pub const PRIVACY_POLICY: &str = "Privacy Policy";

/// Opens the privacy policy in the browser, as the app's other web links do.
pub fn open_privacy_policy(cx: &mut App) {
    cx.open_url(PRIVACY_POLICY_URL);
}

/// The terminal glyph: Agent status as a fitted sheet.
pub fn open_agent_status(context: &SystemContext, cx: &mut App) {
    let view: AnyView = cx
        .new(|cx| agent_status::AgentStatusSheet::new(context.clone(), cx))
        .into();
    context.present(view, false, cx);
}

/// The message glyph: Feedback as a fitted sheet.
pub fn open_feedback(context: &SystemContext, cx: &mut App) {
    let view: AnyView = cx
        .new(|_| feedback::FeedbackSheet::new(context.clone()))
        .into();
    context.present(view, false, cx);
}

/// Release notes, pushed above the left panel.
pub fn open_release_notes(navigator: &Entity<Navigator>, window: &mut Window, cx: &mut App) {
    navigator.update(cx, |navigator, cx| {
        navigator.push(Route::Panel(PanelRoute::ReleaseNotes), window, cx);
    });
}

/// Release notes from a sheet: the sheet goes down and the notes are pushed.
pub fn open_release_notes_from_sheet(context: &SystemContext, window: &mut Window, cx: &mut App) {
    context
        .shell
        .sheets
        .update(cx, |sheets, cx| sheets.dismiss(cx));
    if let Some(navigator) = context.navigator() {
        open_release_notes(&navigator, window, cx);
    }
}

/// This build's release as Settings lists it (release-button.tsx): `v` and the version.
pub fn version_chip_label() -> String {
    crate::services::system::version_label(crate::services::system::current_version())
}

/// The screen `screen_factory` builds for `PanelRoute::ReleaseNotes`; it pops
/// itself with `navigator`.
pub fn release_notes_screen(navigator: gpui::WeakEntity<Navigator>, cx: &mut App) -> AnyView {
    cx.new(|_| release_notes::ReleaseNotesScreen::new(navigator))
        .into()
}
