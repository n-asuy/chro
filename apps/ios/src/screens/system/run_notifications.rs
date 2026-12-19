//! Local notifications for sessions that finish or start waiting for an
//! answer while the app is in the background (the desktop's
//! task_notifications.rs, with its words), gated by Settings ›
//! Notifications. Tapping one opens that session.
//!
//! - The first list the phone holds is a silent baseline; afterwards a
//!   session whose run ends completed or failed, or that starts waiting for
//!   the user, is announced. In the foreground nothing is posted, but the
//!   baseline still moves, so a change seen on screen is never announced
//!   after the app leaves it.
//! - Turning a kind off (or all of them) forgets the baseline, as the
//!   desktop does; turning it on again starts from a new one.
//! - On iOS, leaving the app asks the system for background time, so the
//!   desktop's link stays up (and runs ending meanwhile are announced) for as
//!   long as iOS allows.
use crate::bridge::notifications::{self, LocalNotification, NotificationPermission};
use crate::services::sessions::SessionSummary;
use crate::services::settings::DeviceSettings;
use crate::shell::Route;
use gpui::{App, AppLifecyclePhase, Context, Global, Subscription};
use std::collections::HashMap;
use std::rc::Rc;

/// A notification's id names the session it opens.
const ID_PREFIX: &str = "session:";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunAlertKind {
    Completed,
    Failed,
    InputNeeded,
}

impl RunAlertKind {
    /// The desktop's titles (en.json `notificationTaskCompleteTitle` and the others).
    pub fn title(self) -> &'static str {
        match self {
            Self::Completed => "Task complete",
            Self::Failed => "Task failed",
            Self::InputNeeded => "Waiting for your answer",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunAlert {
    pub kind: RunAlertKind,
    pub session_id: String,
    pub project_id: String,
    /// The session's title, as the desktop's body.
    pub body: String,
}

impl RunAlert {
    /// One notification per session: a newer one replaces the one before.
    pub fn notification(&self) -> LocalNotification {
        LocalNotification {
            id: notification_id(&self.session_id),
            title: self.kind.title().to_owned(),
            body: self.body.clone(),
            thread: Some(self.project_id.clone()),
        }
    }
}

pub fn notification_id(session_id: &str) -> String {
    format!("{ID_PREFIX}{session_id}")
}

/// The session a tapped notification opens.
pub fn session_of(notification_id: &str) -> Option<&str> {
    notification_id
        .strip_prefix(ID_PREFIX)
        .filter(|id| !id.is_empty())
}

/// Settings › Notifications as the notifier reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlertSwitches {
    pub on_complete: bool,
    pub on_input: bool,
}

impl AlertSwitches {
    pub const OFF: Self = Self {
        on_complete: false,
        on_input: false,
    };

    pub fn read(device: &DeviceSettings) -> Self {
        let enabled = device.switch(DeviceSettings::NOTIFICATIONS_ENABLED);
        Self {
            on_complete: enabled && device.switch(DeviceSettings::NOTIFY_ON_TASK_COMPLETE),
            on_input: enabled && device.switch(DeviceSettings::NOTIFY_ON_INPUT_NEEDED),
        }
    }

    fn any(self) -> bool {
        self.on_complete || self.on_input
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Signal {
    finished: Option<RunAlertKind>,
    awaiting_input: bool,
}

impl Signal {
    fn of(session: &SessionSummary) -> Self {
        // An attached run reads as running whatever the stored status says.
        let finished = match session.status.as_str() {
            _ if session.is_running => None,
            "completed" => Some(RunAlertKind::Completed),
            "failed" => Some(RunAlertKind::Failed),
            _ => None,
        };
        Self {
            finished,
            awaiting_input: session.awaiting_input,
        }
    }
}

/// What changed between the lists the phone held (TaskNotificationTracker).
#[derive(Default)]
pub struct RunAlertTracker {
    signals: HashMap<String, Signal>,
    baseline_captured: bool,
}

impl RunAlertTracker {
    /// Completions come before questions, as on the desktop.
    pub fn observe(
        &mut self,
        sessions: &[SessionSummary],
        switches: AlertSwitches,
        in_background: bool,
    ) -> Vec<RunAlert> {
        if !switches.any() {
            self.signals.clear();
            self.baseline_captured = false;
            return Vec::new();
        }
        let mut completed = Vec::new();
        let mut waiting = Vec::new();
        let mut next = HashMap::with_capacity(sessions.len());
        for session in sessions {
            let signal = Signal::of(session);
            if let Some(before) = self.signals.get(&session.id) {
                let alert = |kind| RunAlert {
                    kind,
                    session_id: session.id.clone(),
                    project_id: session.project_id.clone(),
                    body: session.display_title().to_owned(),
                };
                if switches.on_complete && before.finished.is_none() {
                    if let Some(kind) = signal.finished {
                        completed.push(alert(kind));
                    }
                }
                if switches.on_input && !before.awaiting_input && signal.awaiting_input {
                    waiting.push(alert(RunAlertKind::InputNeeded));
                }
            }
            next.insert(session.id.clone(), signal);
        }
        self.signals = next;
        if !self.baseline_captured {
            self.baseline_captured = true;
            return Vec::new();
        }
        if !in_background {
            return Vec::new();
        }
        completed.extend(waiting);
        completed
    }
}

/// Shows a notification (the UIKit bridge; a recorder in tests).
pub type Post = Rc<dyn Fn(LocalNotification, &mut App)>;

/// Watches the session list the workspace holds and posts its alerts.
pub struct RunNotifier {
    tracker: RunAlertTracker,
    in_background: bool,
    asked_permission: bool,
    post: Post,
    #[cfg(target_os = "ios")]
    background_time: Option<background::BackgroundTime>,
    _lifecycle: Subscription,
}

impl RunNotifier {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::with_post(
            Rc::new(|notification, cx: &mut App| {
                notifications::post(notification, cx).detach();
            }),
            cx,
        )
    }

    pub fn with_post(post: Post, cx: &mut Context<Self>) -> Self {
        open_tapped_sessions(cx);
        let this = cx.weak_entity();
        let lifecycle = cx.on_app_lifecycle(move |phase, cx| {
            let background = match phase {
                AppLifecyclePhase::Background | AppLifecyclePhase::Disconnected => true,
                AppLifecyclePhase::Foreground | AppLifecyclePhase::Active => false,
                // Control Center or a call banner: still on screen.
                AppLifecyclePhase::Inactive => return,
            };
            this.update(cx, |this, cx| this.set_in_background(background, cx))
                .ok();
        });
        Self {
            tracker: RunAlertTracker::default(),
            in_background: false,
            asked_permission: false,
            post,
            #[cfg(target_os = "ios")]
            background_time: None,
            _lifecycle: lifecycle,
        }
    }

    pub fn set_in_background(&mut self, in_background: bool, cx: &mut Context<Self>) {
        self.in_background = in_background;
        #[cfg(target_os = "ios")]
        {
            self.background_time = in_background.then(background::BackgroundTime::begin);
        }
        let _ = cx;
    }

    /// The workspace's latest list. The first one with a switch on asks for
    /// permission when it was never asked.
    pub fn observe(
        &mut self,
        sessions: &[SessionSummary],
        switches: AlertSwitches,
        cx: &mut Context<Self>,
    ) {
        if switches.any() && !self.asked_permission {
            self.asked_permission = true;
            ask_permission_if_undetermined(cx);
        }
        for alert in self.tracker.observe(sessions, switches, self.in_background) {
            (self.post)(alert.notification(), cx);
        }
    }
}

/// Asks iOS for permission to notify unless it was asked before (the
/// answer stands until changed in the Settings app).
pub fn ask_permission_if_undetermined(cx: &mut App) {
    let permission = notifications::permission(cx);
    cx.spawn(async move |cx| {
        if permission.await == NotificationPermission::Undetermined {
            cx.update(notifications::request_permission).await;
        }
    })
    .detach();
}

struct TapsInstalled;

impl Global for TapsInstalled {}

/// A tapped notification opens its session on the active desktop, unless
/// that session is already on screen.
fn open_tapped_sessions(cx: &mut App) {
    if cx.has_global::<TapsInstalled>() {
        return;
    }
    cx.set_global(TapsInstalled);
    notifications::on_open(cx, |id, cx| {
        let Some(session_id) = session_of(&id).map(str::to_owned) else {
            return;
        };
        let Some(workspace) = crate::screens::sessions::store::active(cx) else {
            return;
        };
        let Some(window) = cx.windows().into_iter().next() else {
            return;
        };
        let route = Route::Session {
            id: session_id.clone(),
        };
        window
            .update(cx, |_, window, cx| {
                let on_screen = workspace
                    .read(cx)
                    .navigator()
                    .is_some_and(|nav| nav.read(cx).top() == Some(&route));
                if !on_screen {
                    workspace.update(cx, |workspace, cx| {
                        workspace.open_session(&session_id, window, cx)
                    });
                }
            })
            .ok();
    });
}

#[cfg(target_os = "ios")]
mod background {
    use crate::bridge::native::main_thread;
    use block2::RcBlock;
    use objc2_foundation::NSString;
    use objc2_ui_kit::{UIApplication, UIBackgroundTaskIdentifier, UIBackgroundTaskInvalid};
    use std::cell::Cell;
    use std::rc::Rc;

    /// Background time asked of iOS; ended when dropped or when iOS takes it back.
    pub(super) struct BackgroundTime(Rc<Cell<UIBackgroundTaskIdentifier>>);

    impl BackgroundTime {
        pub(super) fn begin() -> Self {
            let id = Rc::new(Cell::new(unsafe { UIBackgroundTaskInvalid }));
            let expired = {
                let id = id.clone();
                RcBlock::new(move || end(&id))
            };
            let app = UIApplication::sharedApplication(main_thread());
            id.set(app.beginBackgroundTaskWithName_expirationHandler(
                Some(&NSString::from_str("chro run notifications")),
                Some(&expired),
            ));
            Self(id)
        }
    }

    fn end(id: &Cell<UIBackgroundTaskIdentifier>) {
        let invalid = unsafe { UIBackgroundTaskInvalid };
        let current = id.replace(invalid);
        if current != invalid {
            UIApplication::sharedApplication(main_thread()).endBackgroundTask(current);
        }
    }

    impl Drop for BackgroundTime {
        fn drop(&mut self) {
            end(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::composer::AgentKind;
    use chrono::{TimeZone, Utc};
    use gpui::{AppContext, TestAppContext};
    use std::cell::RefCell;

    fn session(id: &str, status: &str, running: bool, awaiting: bool) -> SessionSummary {
        let at = Utc.with_ymd_and_hms(2026, 12, 5, 9, 0, 0).unwrap();
        SessionSummary {
            id: id.to_owned(),
            short_id: id[..1].to_owned(),
            project_id: "p1".to_owned(),
            title: Some(format!("Session {id}")),
            status: status.to_owned(),
            is_running: running,
            awaiting_input: awaiting,
            worktree_deleted: false,
            delegated_from_id: None,
            forked_from_title: None,
            note: None,
            summary: None,
            agent: AgentKind::claude_code(),
            last_executor: Some("CLAUDE_CODE".to_owned()),
            model: None,
            branch: None,
            target_branch: None,
            icon: None,
            merge_state: None,
            created_at: at,
            updated_at: at,
        }
    }

    const ON: AlertSwitches = AlertSwitches {
        on_complete: true,
        on_input: true,
    };

    #[test]
    fn the_first_list_is_a_silent_baseline() {
        let mut tracker = RunAlertTracker::default();
        let list = [session("a", "completed", false, true)];
        assert!(tracker.observe(&list, ON, true).is_empty());
    }

    #[test]
    fn a_run_that_ends_or_starts_waiting_in_the_background_is_announced_completions_first() {
        let mut tracker = RunAlertTracker::default();
        tracker.observe(
            &[
                session("a", "in_progress", true, false),
                session("b", "completed", true, false),
                session("c", "in_progress", true, false),
            ],
            ON,
            true,
        );
        let alerts = tracker.observe(
            &[
                session("a", "in_progress", true, true),
                session("b", "completed", false, false),
                session("c", "failed", false, false),
            ],
            ON,
            true,
        );
        let kinds: Vec<(RunAlertKind, &str)> = alerts
            .iter()
            .map(|a| (a.kind, a.session_id.as_str()))
            .collect();
        assert_eq!(
            kinds,
            [
                (RunAlertKind::Completed, "b"),
                (RunAlertKind::Failed, "c"),
                (RunAlertKind::InputNeeded, "a"),
            ]
        );
        assert_eq!(
            alerts[0].notification(),
            LocalNotification {
                id: "session:b".into(),
                title: "Task complete".into(),
                body: "Session b".into(),
                thread: Some("p1".into()),
            }
        );
    }

    #[test]
    fn a_change_seen_in_the_foreground_is_never_announced_later() {
        let mut tracker = RunAlertTracker::default();
        tracker.observe(&[session("a", "in_progress", true, false)], ON, false);
        assert!(tracker
            .observe(&[session("a", "completed", false, false)], ON, false)
            .is_empty());
        assert!(tracker
            .observe(&[session("a", "completed", false, false)], ON, true)
            .is_empty());
    }

    #[test]
    fn each_switch_gates_its_kind_and_all_off_forgets_the_baseline() {
        let only_input = AlertSwitches {
            on_complete: false,
            on_input: true,
        };
        let mut tracker = RunAlertTracker::default();
        tracker.observe(
            &[session("a", "in_progress", true, false)],
            only_input,
            true,
        );
        assert!(tracker
            .observe(&[session("a", "completed", false, false)], only_input, true)
            .is_empty());

        tracker.observe(&[session("a", "in_progress", true, false)], ON, true);
        tracker.observe(&[], AlertSwitches::OFF, true);
        // On again: a new baseline, so this change is not announced.
        assert!(tracker
            .observe(&[session("a", "completed", false, false)], ON, true)
            .is_empty());
    }

    #[test]
    fn a_new_session_or_one_already_waiting_is_not_announced() {
        let mut tracker = RunAlertTracker::default();
        tracker.observe(&[session("a", "pending", false, true)], ON, true);
        let alerts = tracker.observe(
            &[
                session("a", "pending", false, true),
                session("b", "completed", false, false),
            ],
            ON,
            true,
        );
        assert!(alerts.is_empty());
    }

    #[test]
    fn the_switches_read_from_the_phone_with_the_master_switch_over_both() {
        let defaults = std::sync::Arc::new(crate::store::MemoryDefaults::default());
        let device = DeviceSettings::new(defaults);
        assert_eq!(AlertSwitches::read(&device), ON);
        device.set_switch(DeviceSettings::NOTIFY_ON_INPUT_NEEDED, false);
        assert_eq!(
            AlertSwitches::read(&device),
            AlertSwitches {
                on_complete: true,
                on_input: false
            }
        );
        device.set_switch(DeviceSettings::NOTIFICATIONS_ENABLED, false);
        assert_eq!(AlertSwitches::read(&device), AlertSwitches::OFF);
    }

    #[test]
    fn a_notification_id_names_its_session() {
        assert_eq!(session_of(&notification_id("s-1")), Some("s-1"));
        assert_eq!(session_of("session:"), None);
        assert_eq!(session_of("other:s-1"), None);
    }

    #[gpui::test]
    fn the_notifier_posts_only_while_the_app_is_in_the_background(cx: &mut TestAppContext) {
        let posted: Rc<RefCell<Vec<LocalNotification>>> = Rc::default();
        let recorder = posted.clone();
        let notifier = cx.new(|cx| {
            RunNotifier::with_post(Rc::new(move |n, _| recorder.borrow_mut().push(n)), cx)
        });
        let observe = |list: Vec<SessionSummary>, cx: &mut TestAppContext| {
            notifier.update(cx, |n, cx| n.observe(&list, ON, cx));
        };
        observe(vec![session("a", "in_progress", true, false)], cx);
        observe(vec![session("a", "in_progress", true, true)], cx);
        assert!(posted.borrow().is_empty());

        notifier.update(cx, |n, cx| n.set_in_background(true, cx));
        observe(vec![session("a", "completed", false, false)], cx);
        assert_eq!(posted.borrow().len(), 1);
        assert_eq!(posted.borrow()[0].title, "Task complete");

        notifier.update(cx, |n, cx| n.set_in_background(false, cx));
        observe(vec![session("a", "in_progress", true, true)], cx);
        assert_eq!(posted.borrow().len(), 1);
    }
}
