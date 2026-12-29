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
//! - A session that waits on a question is announced with the question: its
//!   title, `Question · N min left` and the question. A single question of
//!   at most three short choices gets a button per choice and `Reply…`
//!   (answered as Other) when the notification is pressed and held; the
//!   answer goes to the desktop with the app in the background, and the
//!   notification comes back if it could not be delivered.
use crate::bridge::notifications::{
    self, Actions, LocalNotification, NotificationPermission, Response,
};
use crate::services::conversation::{
    time_left, AnswerPair, ApprovalResponse, ConversationService, PendingApproval, WaitingApproval,
};
use crate::services::sessions::SessionSummary;
use crate::services::settings::DeviceSettings;
use crate::shell::Route;
use chrono::{DateTime, Utc};
use gpui::{App, AppLifecyclePhase, Context, Global, Subscription};
use std::cell::RefCell;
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
            ..Default::default()
        }
    }

    /// The notification of a session waiting on `waiting`: the session's
    /// title, `Question · N min left`, the question; buttons when the
    /// question can be answered from the notification. A tool approval keeps
    /// the plain notification.
    pub fn question(
        &self,
        waiting: &WaitingApproval,
        now: DateTime<Utc>,
    ) -> (LocalNotification, Option<AskedQuestion>) {
        let PendingApproval::Question {
            approval_id,
            questions,
        } = &waiting.approval
        else {
            return (self.notification(), None);
        };
        let Some(first) = questions.first() else {
            return (self.notification(), None);
        };
        let kind = match questions.len() {
            1 => "Question".to_owned(),
            n => format!("{n} questions"),
        };
        let subtitle = match waiting.timeout_at {
            Some(at) => format!("{kind} \u{b7} {}", time_left(at, now)),
            None => kind,
        };
        let answerable = questions.len() == 1
            && !first.multi_select
            && (1..=MAX_CHOICES).contains(&first.options.len())
            && first
                .options
                .iter()
                .all(|o| o.description.chars().count() <= SHORT_DESCRIPTION);
        let asked = answerable.then(|| AskedQuestion {
            approval_id: approval_id.clone(),
            question: first.question.clone(),
            choices: first.options.iter().map(|o| o.label.clone()).collect(),
        });
        let notification = LocalNotification {
            id: notification_id(&self.session_id),
            title: self.body.clone(),
            subtitle: Some(subtitle),
            body: first.question.clone(),
            thread: Some(self.project_id.clone()),
            actions: asked.as_ref().map(|_| Actions {
                choices: first
                    .options
                    .iter()
                    .map(|o| o.shown().0.to_owned())
                    .collect(),
                reply: true,
            }),
        };
        (notification, asked)
    }
}

/// At most this many choices become buttons.
pub const MAX_CHOICES: usize = 3;
/// A choice whose description is longer needs reading on the screen.
pub const SHORT_DESCRIPTION: usize = 40;

/// A question a notification asks, kept to turn its buttons into an answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskedQuestion {
    pub approval_id: String,
    pub question: String,
    /// The labels as the agent wrote them: the answer sends one back verbatim.
    pub choices: Vec<String>,
}

impl AskedQuestion {
    /// The answer a button gives; Open answers nothing.
    pub fn response(&self, response: &Response) -> Option<ApprovalResponse> {
        let answer = match response {
            Response::Open => return None,
            Response::Choose(index) => self.choices.get(*index)?.clone(),
            Response::Reply(text) => text.clone(),
        };
        Some(ApprovalResponse::Answered(vec![AnswerPair {
            question: self.question.clone(),
            answer,
        }]))
    }
}

/// The questions the shown notifications ask, by session, with what was
/// posted (posted again when an answer could not be delivered), and how to
/// answer them.
#[derive(Clone)]
struct AskedQuestions {
    service: ConversationService,
    asked: Rc<RefCell<HashMap<String, (AskedQuestion, LocalNotification)>>>,
}

impl Global for AskedQuestions {}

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
    /// Reads what a waiting session asks; without it the plain notification is posted.
    service: Option<ConversationService>,
    #[cfg(target_os = "ios")]
    background_time: Option<background::BackgroundTime>,
    _lifecycle: Subscription,
}

impl RunNotifier {
    pub fn new(service: ConversationService, cx: &mut Context<Self>) -> Self {
        let mut notifier = Self::with_post(
            Rc::new(|notification, cx: &mut App| {
                notifications::post(notification, cx).detach();
            }),
            cx,
        );
        cx.set_global(AskedQuestions {
            service: service.clone(),
            asked: Rc::default(),
        });
        notifier.service = Some(service);
        notifier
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
            service: None,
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
            match (&self.service, alert.kind) {
                (Some(service), RunAlertKind::InputNeeded) => {
                    self.post_question(alert, service.waiting_approvals(), cx)
                }
                _ => (self.post)(alert.notification(), cx),
            }
        }
    }

    /// Posts what the session asks once it is read; the plain notification
    /// when it cannot be.
    fn post_question(
        &self,
        alert: RunAlert,
        approvals: impl std::future::Future<
                Output = Result<HashMap<String, WaitingApproval>, crate::api::ApiError>,
            > + 'static,
        cx: &mut Context<Self>,
    ) {
        let post = self.post.clone();
        cx.spawn(async move |_, cx| {
            let waiting = approvals
                .await
                .ok()
                .and_then(|mut all| all.remove(&alert.session_id));
            cx.update(|cx| {
                let Some(waiting) = waiting else {
                    return post(alert.notification(), cx);
                };
                let (notification, asked) = alert.question(&waiting, Utc::now());
                if let (Some(asked), Some(known)) = (asked, cx.try_global::<AskedQuestions>()) {
                    known
                        .asked
                        .borrow_mut()
                        .insert(alert.session_id.clone(), (asked, notification.clone()));
                }
                post(notification, cx);
            })
        })
        .detach();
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
    notifications::on_open(cx, |id, response, cx| {
        let Some(session_id) = session_of(&id).map(str::to_owned) else {
            return;
        };
        if response != Response::Open {
            return answer(session_id, &response, cx);
        }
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

/// Sends the answer a notification's button gave; the notification comes
/// back when it does not reach the desktop.
fn answer(session_id: String, response: &Response, cx: &mut App) {
    let Some(known) = cx.try_global::<AskedQuestions>().cloned() else {
        return;
    };
    let Some((asked, notification)) = known.asked.borrow().get(&session_id).cloned() else {
        return;
    };
    let Some(answer) = asked.response(response) else {
        return;
    };
    let sent = known.service.respond(&asked.approval_id, &answer);
    #[cfg(target_os = "ios")]
    let background_time = background::BackgroundTime::begin();
    cx.spawn(async move |cx| {
        let delivered = sent.await.is_ok();
        cx.update(|cx| {
            if delivered {
                known.asked.borrow_mut().remove(&session_id);
            } else {
                notifications::post(notification, cx).detach();
            }
        });
        #[cfg(target_os = "ios")]
        drop(background_time);
    })
    .detach();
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
                ..Default::default()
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

    fn waiting(options: &[(&str, &str)], questions: usize, multi: bool) -> WaitingApproval {
        use crate::services::conversation::{Question, QuestionOption};
        let question = |n: usize| Question {
            question: format!("How should the run go on? {n}"),
            header: "Space".into(),
            options: options
                .iter()
                .map(|(label, description)| QuestionOption {
                    label: (*label).into(),
                    description: (*description).into(),
                })
                .collect(),
            multi_select: multi,
        };
        WaitingApproval {
            approval: PendingApproval::Question {
                approval_id: "ap-1".into(),
                questions: (1..=questions).map(question).collect(),
            },
            requested_at: None,
            timeout_at: Some(Utc.with_ymd_and_hms(2026, 12, 23, 19, 49, 0).unwrap()),
        }
    }

    fn waiting_alert() -> RunAlert {
        RunAlert {
            kind: RunAlertKind::InputNeeded,
            session_id: "s1".into(),
            project_id: "p1".into(),
            body: "Continue the untested web checks".into(),
        }
    }

    #[test]
    fn a_question_is_announced_with_its_time_left_and_its_choices_as_buttons() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 18, 52, 0).unwrap();
        let (notification, asked) = waiting_alert().question(
            &waiting(
                &[
                    ("Continue with light evidence (Recommended)", ""),
                    ("Wait for space", ""),
                ],
                1,
                false,
            ),
            now,
        );
        assert_eq!(notification.title, "Continue the untested web checks");
        assert_eq!(
            notification.subtitle.as_deref(),
            Some("Question \u{b7} 57 min left")
        );
        assert_eq!(notification.body, "How should the run go on? 1");
        assert_eq!(
            notification.actions,
            Some(Actions {
                choices: vec![
                    "Continue with light evidence".into(),
                    "Wait for space".into()
                ],
                reply: true,
            })
        );
        let asked = asked.unwrap();
        assert_eq!(
            asked.response(&Response::Choose(0)),
            Some(ApprovalResponse::Answered(vec![AnswerPair {
                question: "How should the run go on? 1".into(),
                answer: "Continue with light evidence (Recommended)".into(),
            }])),
            "the label goes back as the agent wrote it"
        );
        assert_eq!(
            asked.response(&Response::Reply("Free up space first".into())),
            Some(ApprovalResponse::Answered(vec![AnswerPair {
                question: "How should the run go on? 1".into(),
                answer: "Free up space first".into(),
            }]))
        );
        assert_eq!(asked.response(&Response::Open), None);
        assert_eq!(asked.response(&Response::Choose(5)), None);
    }

    #[test]
    fn questions_that_need_the_screen_are_announced_without_buttons() {
        let now = Utc.with_ymd_and_hms(2026, 12, 23, 18, 52, 0).unwrap();
        let long = "Opens a Chrome profile so you sign in yourself; work continues after login.";
        let cases = [
            waiting(&[("a", ""), ("b", ""), ("c", ""), ("d", "")], 1, false),
            waiting(&[("a", long), ("b", "")], 1, false),
            waiting(&[("a", ""), ("b", "")], 1, true),
            waiting(&[("a", ""), ("b", "")], 3, false),
        ];
        for case in &cases {
            let (notification, asked) = waiting_alert().question(case, now);
            assert_eq!(notification.actions, None);
            assert_eq!(asked, None);
        }
        let (several, _) = waiting_alert().question(&cases[3], now);
        assert_eq!(
            several.subtitle.as_deref(),
            Some("3 questions \u{b7} 57 min left")
        );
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
