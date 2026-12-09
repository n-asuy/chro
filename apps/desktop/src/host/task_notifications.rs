//! Native desktop notifications: macOS Notification Center through one
//! persistent delegate, Windows toasts, and a log line elsewhere. A click on a
//! delivered notification runs its activation callback once; the callers
//! decide what a click opens.

/// What a native notification shows.
pub(crate) struct NativeNotification {
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) sound: bool,
}

/// Runs at most once, when the user clicks the delivered notification.
pub(crate) type Activation = Box<dyn FnOnce() + Send>;

pub(crate) fn show(notification: NativeNotification, activate: Activation) {
    platform::show(notification, activate);
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn notification_bundle_id(debug: bool) -> &'static str {
    if debug {
        "com.apple.Terminal"
    } else {
        "com.chro-ai.desktop"
    }
}

/// Where a click on each delivered notification leads, keyed by the
/// notification's identifier. Notification Center keeps banners until the
/// user clears them, so the table keeps only the newest routes.
#[cfg(any(target_os = "macos", test))]
pub(crate) struct NotificationRoutes<T> {
    order: std::collections::VecDeque<String>,
    routes: std::collections::HashMap<String, T>,
}

#[cfg(any(target_os = "macos", test))]
impl<T> NotificationRoutes<T> {
    pub(crate) const CAPACITY: usize = 256;

    pub(crate) fn new() -> Self {
        Self {
            order: std::collections::VecDeque::new(),
            routes: std::collections::HashMap::new(),
        }
    }

    pub(crate) fn insert(&mut self, identifier: String, route: T) {
        while self.routes.len() >= Self::CAPACITY {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.routes.remove(&oldest);
        }
        self.order.push_back(identifier.clone());
        self.routes.insert(identifier, route);
    }

    pub(crate) fn take(&mut self, identifier: &str) -> Option<T> {
        let route = self.routes.remove(identifier)?;
        self.order.retain(|entry| entry != identifier);
        Some(route)
    }
}

/// Writes `bytes` to `name` in `directory` unless the file already holds them,
/// so a file staged by an earlier build is replaced. The new file is renamed
/// into place, so a reader never sees a partial one.
#[cfg(any(target_os = "macos", test))]
fn stage_file(directory: &std::path::Path, name: &str, bytes: &[u8]) -> Option<std::path::PathBuf> {
    use std::io::Write as _;
    let path = directory.join(name);
    if std::fs::read(&path).is_ok_and(|current| current == bytes) {
        return Some(path);
    }
    std::fs::create_dir_all(directory).ok()?;
    let mut staged = tempfile::NamedTempFile::new_in(directory).ok()?;
    staged.write_all(bytes).ok()?;
    staged.persist(&path).ok()?;
    Some(path)
}

/// One persistent Notification Center delegate receives every click on the
/// main thread. Delivery is asynchronous, so nothing waits or polls for a
/// response, and the cost does not grow with unanswered notifications.
#[cfg(target_os = "macos")]
#[allow(deprecated)] // NSUserNotification is the only API that works without an app bundle.
mod platform {
    use std::cell::{OnceCell, RefCell};
    use std::sync::OnceLock;

    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Imp, NSObjectProtocol, Sel};
    use objc2::{
        define_class, msg_send, sel, AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly,
    };
    use objc2_app_kit::{NSImage, NSWorkspace};
    use objc2_foundation::{
        NSBundle, NSNumber, NSObject, NSObjectNSKeyValueCoding, NSString, NSUserNotification,
        NSUserNotificationActivationType, NSUserNotificationCenter,
        NSUserNotificationCenterDelegate, NSUserNotificationDefaultSoundName,
    };

    use super::{Activation, NativeNotification, NotificationRoutes};

    struct Route {
        activate: Activation,
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements and this class
        // does not implement Drop.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "ChroNotificationCenterDelegate"]
        #[ivars = RefCell<NotificationRoutes<Route>>]
        struct NotificationDelegate;

        unsafe impl NSObjectProtocol for NotificationDelegate {}

        unsafe impl NSUserNotificationCenterDelegate for NotificationDelegate {
            #[unsafe(method(userNotificationCenter:didActivateNotification:))]
            fn did_activate(
                &self,
                center: &NSUserNotificationCenter,
                notification: &NSUserNotification,
            ) {
                let identifier = notification.identifier().map(|id| id.to_string());
                let route = identifier.and_then(|id| self.ivars().borrow_mut().take(&id));
                let clicked = notification.activationType()
                    == NSUserNotificationActivationType::ContentsClicked;
                if let Some(route) = route.filter(|_| clicked) {
                    (route.activate)();
                }
                center.removeDeliveredNotification(notification);
            }
        }
    );

    impl NotificationDelegate {
        fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(RefCell::new(NotificationRoutes::new()));
            // SAFETY: NSObject's designated initializer.
            unsafe { msg_send![super(this), init] }
        }
    }

    thread_local! {
        static DELEGATE: OnceCell<Retained<NotificationDelegate>> = const { OnceCell::new() };
    }

    pub(super) fn show(notification: NativeNotification, activate: Activation) {
        let Some(mtm) = MainThreadMarker::new() else {
            tracing::warn!(target: "notification", "notification shown off the main thread");
            return;
        };
        install_application_identity();
        let center = NSUserNotificationCenter::defaultUserNotificationCenter();
        let identifier = uuid::Uuid::new_v4().to_string();
        DELEGATE.with(|delegate| {
            let delegate = delegate.get_or_init(|| {
                let delegate = NotificationDelegate::new(mtm);
                // SAFETY: the center holds its delegate weakly; this thread
                // local keeps it alive for the life of the main thread.
                unsafe {
                    center.setDelegate(Some(objc2::runtime::ProtocolObject::from_ref(&*delegate)))
                };
                delegate
            });
            delegate
                .ivars()
                .borrow_mut()
                .insert(identifier.clone(), Route { activate });
        });

        let native = NSUserNotification::new();
        native.setIdentifier(Some(&NSString::from_str(&identifier)));
        native.setTitle(Some(&NSString::from_str(&notification.title)));
        native.setInformativeText(Some(&NSString::from_str(&notification.body)));
        native.setHasActionButton(false);
        if notification.sound {
            // SAFETY: an immutable string constant exported by Foundation.
            native.setSoundName(Some(unsafe { NSUserNotificationDefaultSoundName }));
        }
        if let Some(icon) = icon_path().and_then(|path| {
            NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path))
        }) {
            // SAFETY: private but long-standing NSUserNotification keys that
            // replace the sender's icon; unknown keys would raise, these exist
            // on every supported macOS.
            unsafe {
                native.setValue_forKey(Some(&icon), &NSString::from_str("_identityImage"));
                native.setValue_forKey(
                    Some(&NSNumber::new_bool(false)),
                    &NSString::from_str("_identityImageHasBorder"),
                );
            }
        }
        center.deliverNotification(&native);
    }

    /// The bundle identifier Notification Center files notifications under.
    /// An unbundled binary has none, so the main bundle reports the installed
    /// app's identifier, or Terminal's when the app is not installed.
    fn install_application_identity() {
        static IDENTITY: OnceLock<()> = OnceLock::new();
        IDENTITY.get_or_init(|| {
            let wanted = std::env::var("CHRO_GPUI_NOTIFICATION_BUNDLE")
                .unwrap_or_else(|_| super::notification_bundle_id(cfg!(debug_assertions)).into());
            let registered = NSWorkspace::sharedWorkspace()
                .URLForApplicationWithBundleIdentifier(&NSString::from_str(&wanted))
                .is_some();
            let identity = if registered {
                wanted.as_str()
            } else {
                "com.apple.Terminal"
            };
            let main = NSBundle::mainBundle();
            if main
                .bundleIdentifier()
                .is_some_and(|current| current.to_string() == identity)
            {
                return;
            }
            if let Err(error) = report_main_bundle_as(&main, identity) {
                tracing::warn!(
                    target: "notification",
                    %error,
                    identity,
                    "failed to set notification identity"
                );
            }
        });
    }

    static MAIN_BUNDLE: OnceLock<usize> = OnceLock::new();
    static MAIN_BUNDLE_IDENTIFIER: OnceLock<usize> = OnceLock::new();
    static ORIGINAL_BUNDLE_IDENTIFIER: OnceLock<Imp> = OnceLock::new();

    fn report_main_bundle_as(main: &NSBundle, identity: &str) -> Result<(), &'static str> {
        let class = AnyClass::get(c"NSBundle").ok_or("NSBundle class is missing")?;
        let method = class
            .instance_method(sel!(bundleIdentifier))
            .ok_or("NSBundle has no bundleIdentifier")?;
        let _ = MAIN_BUNDLE.set(main as *const NSBundle as usize);
        // Leaked on purpose: the identity answers for the main bundle for the
        // rest of the process.
        let _ =
            MAIN_BUNDLE_IDENTIFIER.set(Retained::into_raw(NSString::from_str(identity)) as usize);
        // Saved before the swap, so a concurrent call never finds it missing.
        let _ = ORIGINAL_BUNDLE_IDENTIFIER.set(method.implementation());
        // SAFETY: `bundle_identifier` has the exact signature of
        // `-[NSBundle bundleIdentifier]` and forwards every other bundle to
        // the original implementation saved above.
        unsafe {
            method.set_implementation(std::mem::transmute::<
                unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *mut NSString,
                Imp,
            >(bundle_identifier));
        }
        Ok(())
    }

    unsafe extern "C-unwind" fn bundle_identifier(this: *mut AnyObject, cmd: Sel) -> *mut NSString {
        if MAIN_BUNDLE.get() == Some(&(this as usize)) {
            if let Some(identity) = MAIN_BUNDLE_IDENTIFIER.get() {
                return *identity as *mut NSString;
            }
        }
        let Some(original) = ORIGINAL_BUNDLE_IDENTIFIER.get() else {
            return std::ptr::null_mut();
        };
        // SAFETY: the saved implementation is NSBundle's own bundleIdentifier.
        unsafe {
            let original = std::mem::transmute::<
                Imp,
                unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> *mut NSString,
            >(*original);
            original(this, cmd)
        }
    }

    pub(super) fn icon_path() -> Option<&'static str> {
        static PATH: OnceLock<Option<String>> = OnceLock::new();
        PATH.get_or_init(|| {
            let encoded = include_str!("../../assets/notification-icon.png.b64");
            let bytes = ::shell::icons::decode_embedded_base64(encoded)?;
            let directory = std::env::temp_dir().join("chro");
            let path = super::stage_file(&directory, "notification-icon.png", &bytes)?;
            Some(path.to_string_lossy().into_owned())
        })
        .as_deref()
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::time::Duration;

    use tauri_winrt_notification::{Sound, Toast};

    use std::sync::Mutex;

    use super::{Activation, NativeNotification};

    pub(super) fn show(notification: NativeNotification, activate: Activation) {
        let spawned = std::thread::Builder::new()
            .name("chro-notification".into())
            .spawn(move || {
                let activate = Mutex::new(Some(activate));
                let toast = Toast::new("com.chro-ai.desktop")
                    .title(&notification.title)
                    .text1(&notification.body)
                    .sound(notification.sound.then_some(Sound::Default))
                    .on_activated(move |_action| {
                        let activate = activate
                            .lock()
                            .unwrap_or_else(|error| error.into_inner())
                            .take();
                        if let Some(activate) = activate {
                            activate();
                        }
                        Ok(())
                    });
                if let Err(error) = toast.show() {
                    tracing::warn!(target: "notification", %error, "Windows notification send failed");
                    return;
                }
                // Keep the WinRT event delegate alive for the toast's normal
                // interaction lifetime so a body click can route back to the
                // exact project/task window.
                std::thread::sleep(Duration::from_secs(60));
            });
        if let Err(error) = spawned {
            tracing::warn!(target: "notification", %error, "notification thread spawn failed");
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod platform {
    use super::{Activation, NativeNotification};

    pub(super) fn show(notification: NativeNotification, _activate: Activation) {
        tracing::info!(
            target: "notification",
            title = notification.title,
            body = notification.body,
            sound = notification.sound,
            "desktop notification"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_notification_identity_matches_packaged_identifier() {
        let id = notification_bundle_id(false);
        assert!(include_str!("../../Cargo.toml").contains(&format!("identifier = \"{id}\"")));
    }

    #[test]
    fn a_click_routes_to_its_own_notification_once() {
        let mut routes = NotificationRoutes::new();
        routes.insert("a".to_string(), 1);
        routes.insert("b".to_string(), 2);
        assert_eq!(routes.take("b"), Some(2));
        assert_eq!(
            routes.take("b"),
            None,
            "a second click on the same banner opens nothing"
        );
        assert_eq!(
            routes.take("unknown"),
            None,
            "banners from an earlier launch are ignored"
        );
        assert_eq!(routes.take("a"), Some(1));
    }

    #[test]
    fn routes_keep_only_the_newest_notifications() {
        let mut routes = NotificationRoutes::new();
        let capacity = NotificationRoutes::<usize>::CAPACITY;
        for index in 0..capacity + 10 {
            routes.insert(index.to_string(), index);
        }
        assert_eq!(routes.routes.len(), capacity);
        assert_eq!(routes.order.len(), capacity);
        assert_eq!(routes.take("9"), None);
        assert_eq!(routes.take("10"), Some(10));
        let newest = capacity + 9;
        assert_eq!(routes.take(&newest.to_string()), Some(newest));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stages_the_exact_pinned_notification_icon() {
        let path = platform::icon_path().expect("icon staged");
        let bytes = std::fs::read(path).expect("icon readable");
        assert_eq!(bytes.len(), 10_359);
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn staging_replaces_a_file_left_by_an_earlier_build() {
        let directory = tempfile::tempdir().unwrap();
        let stale = directory.path().join("icon.png");
        std::fs::write(&stale, b"earlier icon").unwrap();

        let path = stage_file(directory.path(), "icon.png", b"current icon").unwrap();

        assert_eq!(path, stale);
        assert_eq!(std::fs::read(&path).unwrap(), b"current icon");
    }

    #[test]
    fn staging_creates_its_directory() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("chro");

        let path = stage_file(&directory, "icon.png", b"icon").unwrap();

        assert_eq!(std::fs::read(path).unwrap(), b"icon");
    }
}
