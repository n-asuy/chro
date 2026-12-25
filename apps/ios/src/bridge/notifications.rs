//! Local notifications (`UNUserNotificationCenter`).
//!
//! # API
//!
//! - [`permission`] reads whether the app may notify; [`request_permission`]
//!   asks (alert, sound, badge) and resolves to whether it may.
//! - [`post`] shows a [`LocalNotification`] now. It respects the phone's own
//!   switch, Settings › Notifications › Enable Notifications ([`ENABLED_KEY`],
//!   on by default): with it off nothing is posted and the result is
//!   [`Posted::Disabled`]. Notifications show as banners while the app is open
//!   too.
//! - [`remove`] takes posted notifications away by id.
//! - A notification may carry [`Actions`]: a button per choice, `Reply…`
//!   (typed text) and `Open`, shown when it is pressed and held. A choice and
//!   a reply are handled with the app in the background.
//! - [`on_open`] calls back with the id of a notification the user tapped or
//!   acted on and the [`Response`]; a screen maps the id it chose (for
//!   example `session:<id>`) to where to go.
//! - [`become_delegate`] runs at launch: iOS hands the tap that launched the
//!   app to the delegate it finds then, so the tap is kept until the first
//!   [`on_open`] listener is there (after the desktop's workspace opens).
//!
//! On macOS nothing is shown: the permission reads as denied and posting
//! does nothing.
use crate::store::Defaults;
use gpui::{App, Task};

/// The device setting the Notifications pane writes.
pub const ENABLED_KEY: &str = "chro.notifications.enabled";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationPermission {
    Undetermined,
    Granted,
    Denied,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalNotification {
    /// Posting again with the same id replaces the notification.
    pub id: String,
    pub title: String,
    /// A bold line between the title and the body.
    pub subtitle: Option<String>,
    pub body: String,
    /// Notifications with the same thread are grouped.
    pub thread: Option<String>,
    pub actions: Option<Actions>,
}

/// The buttons of a notification pressed and held: one per choice, then
/// `Reply…` and `Open`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Actions {
    pub choices: Vec<String>,
    pub reply: bool,
}

/// What the user did with a notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Response {
    /// Tapped it, or chose Open.
    Open,
    /// Chose the choice at this index.
    Choose(usize),
    /// Typed this into Reply….
    Reply(String),
}

/// The action identifiers the responses come back under.
#[cfg(any(target_os = "ios", test))]
mod action_id {
    pub const REPLY: &str = "reply";
    pub const OPEN: &str = "open";
    const CHOICE: &str = "choice:";

    pub fn choice(index: usize) -> String {
        format!("{CHOICE}{index}")
    }

    /// The response an action identifier stands for; the default (a tap) opens.
    pub fn response(identifier: &str, text: Option<String>) -> Option<super::Response> {
        use super::Response;
        if identifier == REPLY {
            return text
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .map(Response::Reply);
        }
        if let Some(index) = identifier.strip_prefix(CHOICE) {
            return index.parse().ok().map(Response::Choose);
        }
        if identifier == "com.apple.UNNotificationDismissActionIdentifier" {
            return None;
        }
        Some(Response::Open)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Posted {
    Shown,
    /// The phone's switch is off.
    Disabled,
    /// The system refused it (no permission, or an error), in its words.
    Refused(String),
}

/// Whether the phone's own switch lets notifications through. A `Bool` in
/// `UserDefaults` reads as "0" or "1"; absent is on.
pub fn enabled(defaults: &dyn Defaults) -> bool {
    !matches!(
        defaults.string(ENABLED_KEY).as_deref(),
        Some("0" | "false" | "NO")
    )
}

/// Whether the app may show notifications.
pub fn permission(cx: &mut App) -> Task<NotificationPermission> {
    #[cfg(target_os = "ios")]
    {
        cx.spawn(async |_| uikit::permission().await)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = cx;
        Task::ready(NotificationPermission::Denied)
    }
}

/// Asks for alerts, sounds and badges; resolves to whether they are allowed.
pub fn request_permission(cx: &mut App) -> Task<bool> {
    #[cfg(target_os = "ios")]
    {
        cx.spawn(async |_| uikit::request().await)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = cx;
        Task::ready(false)
    }
}

/// Shows the notification now, unless the phone's switch is off.
pub fn post(notification: LocalNotification, cx: &mut App) -> Task<Posted> {
    if !enabled(defaults().as_ref()) {
        return Task::ready(Posted::Disabled);
    }
    #[cfg(target_os = "ios")]
    {
        uikit::install(cx);
        cx.spawn(async move |_| uikit::post(notification).await)
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (notification, cx);
        Task::ready(Posted::Refused(
            "Notifications are not available here".into(),
        ))
    }
}

/// Takes posted notifications away, shown or not yet shown.
pub fn remove(ids: &[String]) {
    #[cfg(target_os = "ios")]
    uikit::remove(ids);
    #[cfg(not(target_os = "ios"))]
    let _ = ids;
}

/// Becomes the notification center's delegate. Called while the app
/// launches, before any screen listens with [`on_open`].
pub fn become_delegate(cx: &mut App) {
    #[cfg(target_os = "ios")]
    uikit::become_delegate(cx);
    #[cfg(not(target_os = "ios"))]
    let _ = cx;
}

/// A notification the user tapped or acted on: its id and what was done.
pub type Tap = (String, Response);

/// Taps on notifications, for whoever listens. A tap that comes while no
/// one listens (the one that launched the app) is kept for the first listener.
#[cfg(any(target_os = "ios", test))]
#[derive(Default)]
pub(crate) struct TapQueue {
    listeners: Vec<futures::channel::mpsc::UnboundedSender<Tap>>,
    unheard: Vec<Tap>,
}

#[cfg(any(target_os = "ios", test))]
impl TapQueue {
    pub(crate) fn listen(&mut self) -> futures::channel::mpsc::UnboundedReceiver<Tap> {
        let (sender, receiver) = futures::channel::mpsc::unbounded();
        for tap in self.unheard.drain(..) {
            let _ = sender.unbounded_send(tap);
        }
        self.listeners.push(sender);
        receiver
    }

    pub(crate) fn deliver(&mut self, tap: Tap) {
        self.listeners
            .retain(|listener| listener.unbounded_send(tap.clone()).is_ok());
        if self.listeners.is_empty() {
            self.unheard.push(tap);
        }
    }
}

/// Calls `opened` with the id of each notification the user taps or acts on
/// from now on, and of the one that launched the app when no one heard it yet.
pub fn on_open(cx: &mut App, opened: impl Fn(String, Response, &mut App) + 'static) {
    #[cfg(target_os = "ios")]
    {
        use futures::StreamExt;
        let mut taps = uikit::install(cx);
        cx.spawn(async move |cx: &mut gpui::AsyncApp| {
            while let Some((id, response)) = taps.next().await {
                cx.update(|cx| opened(id, response, cx));
            }
        })
        .detach();
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (cx, opened);
    }
}

fn defaults() -> std::sync::Arc<dyn Defaults> {
    #[cfg(target_os = "ios")]
    {
        std::sync::Arc::new(crate::store::UserDefaults)
    }
    #[cfg(not(target_os = "ios"))]
    {
        std::sync::Arc::new(crate::store::MemoryDefaults::default())
    }
}

#[cfg(target_os = "ios")]
mod uikit {
    use super::{LocalNotification, NotificationPermission, Posted, TapQueue};
    use crate::bridge::native::main_thread;
    use block2::RcBlock;
    use futures::channel::{mpsc, oneshot};
    use gpui::{App, Global};
    use objc2::rc::Retained;
    use objc2::runtime::{Bool, ProtocolObject};
    use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
    use objc2_foundation::NSSet;
    use objc2_foundation::{NSArray, NSError, NSObject, NSObjectProtocol, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent,
        UNNotification, UNNotificationAction, UNNotificationActionIcon,
        UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions,
        UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
        UNNotificationSettings, UNNotificationSound, UNTextInputNotificationAction,
        UNTextInputNotificationResponse, UNUserNotificationCenter,
        UNUserNotificationCenterDelegate,
    };
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ptr::NonNull;
    use std::sync::Mutex;

    pub(super) struct DelegateState {
        taps: RefCell<TapQueue>,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; the center calls
        // its delegate on the main thread.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ChroNotificationDelegate"]
        #[ivars = DelegateState]
        pub(super) struct NotificationDelegate;

        unsafe impl NSObjectProtocol for NotificationDelegate {}

        unsafe impl UNUserNotificationCenterDelegate for NotificationDelegate {
            /// Shown as a banner (and in the list) while the app is open.
            #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
            fn will_present(
                &self,
                _center: &UNUserNotificationCenter,
                _notification: &UNNotification,
                completion: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
            ) {
                completion.call((UNNotificationPresentationOptions::Banner
                    | UNNotificationPresentationOptions::List
                    | UNNotificationPresentationOptions::Sound,));
            }

            #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
            fn did_receive(
                &self,
                _center: &UNUserNotificationCenter,
                response: &UNNotificationResponse,
                completion: &block2::DynBlock<dyn Fn()>,
            ) {
                let id = response.notification().request().identifier().to_string();
                let text = response
                    .downcast_ref::<UNTextInputNotificationResponse>()
                    .map(|typed| typed.userText().to_string());
                let action = response.actionIdentifier().to_string();
                if let Some(answer) = super::action_id::response(&action, text) {
                    self.ivars().taps.borrow_mut().deliver((id, answer));
                }
                completion.call(());
            }
        }
    );

    impl NotificationDelegate {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(DelegateState {
                taps: RefCell::new(TapQueue::default()),
            });
            unsafe { msg_send![super(this), init] }
        }
    }

    /// The center's delegate, kept for the life of the app (the center holds it weakly).
    struct Installed(Retained<NotificationDelegate>);

    impl Global for Installed {}

    /// Becomes the center's delegate, once.
    pub(super) fn become_delegate(cx: &mut App) {
        if !cx.has_global::<Installed>() {
            let delegate = NotificationDelegate::new(main_thread());
            let center = UNUserNotificationCenter::currentNotificationCenter();
            center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            cx.set_global(Installed(delegate));
        }
    }

    /// A new receiver of taps (the delegate is set first if it is not yet).
    pub(super) fn install(cx: &mut App) -> mpsc::UnboundedReceiver<super::Tap> {
        become_delegate(cx);
        cx.global::<Installed>()
            .0
            .ivars()
            .taps
            .borrow_mut()
            .listen()
    }

    pub(super) async fn permission() -> NotificationPermission {
        let (read, status) = oneshot::channel();
        let read = Mutex::new(Some(read));
        let handler = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            if let Some(read) = read.lock().ok().and_then(|mut r| r.take()) {
                let _ = read.send(status);
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .getNotificationSettingsWithCompletionHandler(&handler);
        match status.await {
            Ok(UNAuthorizationStatus::NotDetermined) => NotificationPermission::Undetermined,
            Ok(
                UNAuthorizationStatus::Authorized
                | UNAuthorizationStatus::Provisional
                | UNAuthorizationStatus::Ephemeral,
            ) => NotificationPermission::Granted,
            _ => NotificationPermission::Denied,
        }
    }

    pub(super) async fn request() -> bool {
        let (answered, answer) = oneshot::channel();
        let answered = Mutex::new(Some(answered));
        let handler = RcBlock::new(move |granted: Bool, _: *mut NSError| {
            if let Some(answered) = answered.lock().ok().and_then(|mut a| a.take()) {
                let _ = answered.send(granted.as_bool());
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert
                    | UNAuthorizationOptions::Sound
                    | UNAuthorizationOptions::Badge,
                &handler,
            );
        answer.await.unwrap_or(false)
    }

    thread_local! {
        /// The action sets of the notifications shown, by notification id;
        /// the center only keeps the set given last.
        static CATEGORIES: RefCell<HashMap<String, Retained<UNNotificationCategory>>> =
            RefCell::new(HashMap::new());
    }

    fn register_categories() {
        let all: Vec<Retained<UNNotificationCategory>> =
            CATEGORIES.with(|c| c.borrow().values().cloned().collect());
        UNUserNotificationCenter::currentNotificationCenter()
            .setNotificationCategories(&NSSet::from_retained_slice(&all));
    }

    /// A category of its own for a notification's buttons; its identifier.
    fn category(id: &str, actions: &super::Actions) -> Retained<NSString> {
        let identifier = NSString::from_str(&format!("chro.actions.{id}"));
        let icon = |name: &str| {
            UNNotificationActionIcon::iconWithSystemImageName(&NSString::from_str(name))
        };
        let mut buttons: Vec<Retained<UNNotificationAction>> = actions
            .choices
            .iter()
            .enumerate()
            .map(|(index, title)| {
                UNNotificationAction::actionWithIdentifier_title_options(
                    &NSString::from_str(&super::action_id::choice(index)),
                    &NSString::from_str(title),
                    UNNotificationActionOptions::empty(),
                )
            })
            .collect();
        if actions.reply {
            let reply =
                UNTextInputNotificationAction::actionWithIdentifier_title_options_icon_textInputButtonTitle_textInputPlaceholder(
                    &NSString::from_str(super::action_id::REPLY),
                    &NSString::from_str("Reply\u{2026}"),
                    UNNotificationActionOptions::empty(),
                    Some(&icon("text.bubble")),
                    &NSString::from_str("Send"),
                    &NSString::from_str(""),
                );
            buttons.push(Retained::into_super(reply));
        }
        buttons.push(
            UNNotificationAction::actionWithIdentifier_title_options_icon(
                &NSString::from_str(super::action_id::OPEN),
                &NSString::from_str("Open"),
                UNNotificationActionOptions::Foreground,
                Some(&icon("arrow.up.forward.app")),
            ),
        );
        let category =
            UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
                &identifier,
                &NSArray::from_retained_slice(&buttons),
                &NSArray::new(),
                UNNotificationCategoryOptions::empty(),
            );
        CATEGORIES.with(|c| c.borrow_mut().insert(id.to_owned(), category));
        register_categories();
        identifier
    }

    pub(super) async fn post(notification: LocalNotification) -> Posted {
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&notification.title));
        if let Some(subtitle) = &notification.subtitle {
            content.setSubtitle(&NSString::from_str(subtitle));
        }
        content.setBody(&NSString::from_str(&notification.body));
        match &notification.actions {
            Some(actions) => content.setCategoryIdentifier(&category(&notification.id, actions)),
            None => {
                if CATEGORIES.with(|c| c.borrow_mut().remove(&notification.id).is_some()) {
                    register_categories();
                }
            }
        }
        if let Some(thread) = &notification.thread {
            content.setThreadIdentifier(&NSString::from_str(thread));
        }
        content.setSound(Some(&UNNotificationSound::defaultSound()));
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&notification.id),
            &content,
            None,
        );
        let (added, outcome) = oneshot::channel::<Option<String>>();
        let added = Mutex::new(Some(added));
        let handler = RcBlock::new(move |error: *mut NSError| {
            let error = unsafe { error.as_ref() }.map(|e| e.localizedDescription().to_string());
            if let Some(added) = added.lock().ok().and_then(|mut a| a.take()) {
                let _ = added.send(error);
            }
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .addNotificationRequest_withCompletionHandler(&request, Some(&handler));
        match outcome.await {
            Ok(None) => Posted::Shown,
            Ok(Some(reason)) => Posted::Refused(reason),
            Err(_) => Posted::Refused("The notification was not added".into()),
        }
    }

    pub(super) fn remove(ids: &[String]) {
        let ids: Vec<Retained<NSString>> = ids.iter().map(|id| NSString::from_str(id)).collect();
        let ids = NSArray::from_retained_slice(&ids);
        let center = UNUserNotificationCenter::currentNotificationCenter();
        center.removeDeliveredNotificationsWithIdentifiers(&ids);
        center.removePendingNotificationRequestsWithIdentifiers(&ids);
        let removed = CATEGORIES.with(|c| {
            let mut categories = c.borrow_mut();
            let before = categories.len();
            for id in &ids {
                categories.remove(&id.to_string());
            }
            categories.len() != before
        });
        if removed {
            register_categories();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::MemoryDefaults;

    #[test]
    fn the_phones_switch_is_on_unless_turned_off() {
        let defaults = MemoryDefaults::default();
        assert!(enabled(&defaults));
        defaults.set_string(ENABLED_KEY, Some("0"));
        assert!(!enabled(&defaults));
        defaults.set_string(ENABLED_KEY, Some("1"));
        assert!(enabled(&defaults));
    }

    fn opened(id: &str) -> Tap {
        (id.to_owned(), Response::Open)
    }

    #[test]
    fn a_tap_before_any_listener_goes_to_the_first_one() {
        use futures::StreamExt;
        let mut queue = TapQueue::default();
        // The app was launched by the tap: no screen listens yet.
        queue.deliver(opened("session:s1"));
        let mut first = queue.listen();
        let mut second = queue.listen();
        queue.deliver(("session:s2".into(), Response::Choose(1)));
        drop(queue);
        let first: Vec<Tap> = futures::executor::block_on(first.by_ref().collect());
        let second: Vec<Tap> = futures::executor::block_on(second.by_ref().collect());
        assert_eq!(
            first,
            [
                opened("session:s1"),
                ("session:s2".into(), Response::Choose(1))
            ]
        );
        assert_eq!(second, [("session:s2".into(), Response::Choose(1))]);
    }

    #[test]
    fn a_listener_that_went_away_is_forgotten() {
        let mut queue = TapQueue::default();
        drop(queue.listen());
        queue.deliver(opened("session:s1"));
        let late = queue.listen();
        drop(queue);
        let late: Vec<Tap> = futures::executor::block_on(futures::StreamExt::collect(late));
        assert_eq!(late, [opened("session:s1")], "kept until someone listens");
    }

    #[test]
    fn action_identifiers_read_back_as_responses() {
        use action_id::{choice, response, OPEN, REPLY};
        assert_eq!(response(&choice(2), None), Some(Response::Choose(2)));
        assert_eq!(
            response(REPLY, Some("  use the light evidence ".into())),
            Some(Response::Reply("use the light evidence".into()))
        );
        assert_eq!(
            response(REPLY, Some("   ".into())),
            None,
            "an empty reply sends nothing"
        );
        assert_eq!(response(OPEN, None), Some(Response::Open));
        assert_eq!(
            response("com.apple.UNNotificationDefaultActionIdentifier", None),
            Some(Response::Open)
        );
        assert_eq!(
            response("com.apple.UNNotificationDismissActionIdentifier", None),
            None
        );
    }
}
