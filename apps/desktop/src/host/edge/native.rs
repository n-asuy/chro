//! Edge window policy and permission-free global input sampling: AppKit on
//! macOS, X11 on Linux. Other platforms do not offer the edge.

use ::shell::edge::input::{InputFilter, Region, RESTING_INTERVAL};
use ::shell::edge::model::{Layer, Sample, Side};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use ::shell::edge::option_tap::KeyState;

/// Where the edge window sits on screen, in the samples' coordinates, as of
/// its last docking. The input thread reads it.
static REGION: std::sync::Mutex<Option<Region>> = std::sync::Mutex::new(None);

fn region() -> Option<Region> {
    *REGION.lock().unwrap_or_else(|error| error.into_inner())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn set_region(region: Region) {
    *REGION.lock().unwrap_or_else(|error| error.into_inner()) = Some(region);
}

/// Samples global input on the calling thread until `samples` closes,
/// sending the samples the edge reads (see [`InputFilter`]).
pub fn sample_input(samples: futures::channel::mpsc::UnboundedSender<Sample>) {
    let started = std::time::Instant::now();
    let mut filter = InputFilter::default();
    while !samples.is_closed() {
        let next = match sample() {
            Some(sample) => {
                let step = filter.step(sample, region(), started.elapsed());
                if step.deliver && samples.unbounded_send(sample).is_err() {
                    return;
                }
                step.next
            }
            None => RESTING_INTERVAL,
        };
        std::thread::sleep(next);
    }
}

#[cfg(any(target_os = "macos", test))]
fn pointer_policy_update(current_ignores: bool, take_pointer: bool) -> Option<bool> {
    let desired = !take_pointer;
    (current_ignores != desired).then_some(desired)
}

/// What the edge asks of app activation in one poll tick.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, PartialEq)]
enum EntryStep<A> {
    /// Make this app the active app, so the input method serves the edge.
    Activate,
    /// Give activation back to the app the edge took it from.
    Return(A),
}

/// Who owns activation while the edge takes text. The edge is a
/// nonactivating panel: it takes key status without making the app active,
/// and the system input method only composes for the active app. So typing
/// in it activates the app, and folding the edge hands activation back to
/// the app that had it, unless the user went elsewhere meanwhile.
#[cfg(any(target_os = "macos", test))]
struct TextEntry<A> {
    previous: Option<A>,
    requested: bool,
}

#[cfg(any(target_os = "macos", test))]
impl<A> TextEntry<A> {
    const fn new() -> Self {
        Self {
            previous: None,
            requested: false,
        }
    }

    fn step_sampled(
        &mut self,
        typing: bool,
        open: bool,
        main_in_front: bool,
        frontmost: impl FnOnce() -> (bool, Option<A>),
    ) -> Option<EntryStep<A>> {
        if main_in_front {
            self.previous = None;
            self.requested = false;
            return None;
        }
        // With no focused input and no activation to hand back, the
        // foreground process cannot affect this state machine. In AppKit,
        // reading its PID can synchronously contact LaunchServices.
        if !typing && self.previous.is_none() {
            self.requested = false;
            return None;
        }
        let (active, previous) = frontmost();
        self.step(typing, open, active, main_in_front, || previous)
    }

    /// `typing`: a text input has focus in the key edge window. `open`: the
    /// edge is expanded or shows a panel. `active`: this app is active.
    /// `frontmost` names the active app when it is another app.
    fn step(
        &mut self,
        typing: bool,
        open: bool,
        active: bool,
        main_in_front: bool,
        frontmost: impl FnOnce() -> Option<A>,
    ) -> Option<EntryStep<A>> {
        if active {
            self.requested = false;
        }
        if main_in_front {
            // The user moved to a main window; activation is theirs now.
            self.previous = None;
            return None;
        }
        if typing {
            if active || self.requested {
                return None;
            }
            self.requested = true;
            self.previous = frontmost();
            return Some(EntryStep::Activate);
        }
        self.requested = false;
        if !active {
            // The user activated another app themselves.
            self.previous = None;
            return None;
        }
        if open {
            return None;
        }
        self.previous.take().map(EntryStep::Return)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use gpui::Window;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{NSEvent, NSScreen, NSWindow, NSWindowCollectionBehavior};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use raw_window_handle::RawWindowHandle;

    pub fn supported() -> bool {
        true
    }

    /// Hides an ordinary main window while the edge stands in for it.
    /// Returns false when it was not on screen (already hidden or minimized).
    pub fn hide_window(window: &Window) -> bool {
        let Some(ns) = ns_window(window) else {
            return false;
        };
        if !ns.isVisible() || ns.isMiniaturized() {
            return false;
        }
        ns.orderOut(None);
        true
    }

    /// Ordering a hidden main window front can synchronously request a
    /// GPUI frame. Wait for the current input dispatch to release the App.
    pub fn reveal_window(window: &Window) {
        if ::shell::activation::suppressed() {
            return;
        }
        if let Some(ns) = ns_window(window).filter(|ns| !ns.isVisible()) {
            on_next_turn(ns, |ns| {
                ns.makeKeyAndOrderFront(None);
                ns.orderFrontRegardless();
            });
        }
    }

    fn on_next_turn(ns: &NSWindow, apply: impl FnOnce(&NSWindow) + Send + 'static) {
        // Retain and release on the main thread, transferring exactly one
        // reference to the queued operation.
        let Some(retained) =
            (unsafe { objc2::rc::Retained::retain(ns as *const NSWindow as *mut NSWindow) })
        else {
            return;
        };
        let pointer = objc2::rc::Retained::into_raw(retained) as usize;
        dispatch::Queue::main().exec_async(move || {
            if let Some(ns) = unsafe { objc2::rc::Retained::from_raw(pointer as *mut NSWindow) } {
                apply(&ns);
            }
        });
    }

    pub fn ns_window(window: &Window) -> Option<&NSWindow> {
        let RawWindowHandle::AppKit(handle) =
            raw_window_handle::HasWindowHandle::window_handle(window)
                .ok()?
                .as_raw()
        else {
            return None;
        };
        let view = handle.ns_view.as_ptr().cast::<AnyObject>();
        let ns: *mut NSWindow = unsafe { objc2::msg_send![view, window] };
        unsafe { ns.as_ref() }
    }

    /// The GPUI content view of `window`, the responder that takes its text
    /// input.
    fn gpui_view(window: &Window) -> Option<&AnyObject> {
        let RawWindowHandle::AppKit(handle) =
            raw_window_handle::HasWindowHandle::window_handle(window)
                .ok()?
                .as_raw()
        else {
            return None;
        };
        unsafe { handle.ns_view.cast::<AnyObject>().as_ptr().as_ref() }
    }

    pub fn configure(window: &Window, capture: bool) {
        let (Some(ns), Some(view)) = (ns_window(window), gpui_view(window)) else {
            return;
        };
        // Style changes synchronously invoke AppKit resize callbacks. Those
        // callbacks must run after the GPUI App borrow used to create the panel.
        let (Some(ns), Some(view)) = (
            unsafe { objc2::rc::Retained::retain(ns as *const NSWindow as *mut NSWindow) },
            unsafe { objc2::rc::Retained::retain(view as *const AnyObject as *mut AnyObject) },
        ) else {
            return;
        };
        let pointers = (
            objc2::rc::Retained::into_raw(ns) as usize,
            objc2::rc::Retained::into_raw(view) as usize,
        );
        dispatch::Queue::main().exec_async(move || {
            let (Some(ns), Some(view)) = (unsafe {
                (
                    objc2::rc::Retained::from_raw(pointers.0 as *mut NSWindow),
                    objc2::rc::Retained::from_raw(pointers.1 as *mut AnyObject),
                )
            }) else {
                return;
            };
            let ns = &*ns;
            // NSPanel's nonactivating style avoids stealing the foreground app
            // while the collapsed strip is shown. GPUI's popup supplies it.
            ns.setHasShadow(false);
            ns.setStyleMask(ns.styleMask() & !objc2_app_kit::NSWindowStyleMask::Titled);
            // Changing the style mask makes AppKit drop the first responder to
            // the window itself. Printable keys and the input method then reach
            // nothing (only key equivalents such as Return still arrive), so
            // hand text input back to the GPUI view.
            let _: bool = unsafe { objc2::msg_send![ns, makeFirstResponder: &*view] };
            ns.setAnimationBehavior(objc2_app_kit::NSWindowAnimationBehavior::None);
            // GPUI's popup uses a titled, full-size-content NSPanel even with no
            // titlebar. AppKit otherwise paints its automatic top separator over
            // the transparent content. The edge supplies all of its own chrome.
            ns.setTitlebarSeparatorStyle(objc2_app_kit::NSTitlebarSeparatorStyle::None);
            ns.setOpaque(false);
            ns.setLevel(if capture {
                CAPTURE_LEVEL
            } else {
                RESTING_LEVEL
            });
            ns.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::IgnoresCycle,
            );
            ns.setExcludedFromWindowsMenu(true);
            ns.setHidesOnDeactivate(false);
            ns.setIgnoresMouseEvents(!capture);
            let _: () = unsafe { objc2::msg_send![ns, setAcceptsMouseMovedEvents: true] };
        });
    }

    /// NSFloatingWindowLevel: above ordinary windows of every app.
    const RESTING_LEVEL: isize = 3;
    /// The focus bar and region picker share the pop-up menu level.
    pub const CAPTURE_LEVEL: isize = 101;
    /// NSStatusWindowLevel: above other apps' floating panels and the Dock,
    /// still below the capture overlay and native menus.
    const ENGAGED_LEVEL: isize = 25;

    pub fn set_layer(window: &Window, layer: Layer) {
        let _profile = ::shell::metrics::idle::detail("edge.native.layer");
        let Some(ns) = ns_window(window) else {
            return;
        };
        let level = match layer {
            Layer::Resting => RESTING_LEVEL,
            Layer::Engaged => ENGAGED_LEVEL,
        };
        if ns.level() == level {
            return;
        }
        ns.setLevel(level);
        if layer == Layer::Engaged && ns.isVisible() {
            ns.orderFrontRegardless();
        }
    }

    pub fn dock(
        window: &Window,
        side: Side,
        capture: bool,
        panel_open: bool,
    ) -> Option<(f32, f32)> {
        let _profile = ::shell::metrics::idle::detail("edge.native.dock");
        let ns = ns_window(window)?;
        let mtm = objc2::MainThreadMarker::new()?;
        let mouse = NSEvent::mouseLocation();
        let screens = NSScreen::screens(mtm);
        let screen = if capture {
            screens.iter().find(|screen| {
                let f = screen.frame();
                mouse.x >= f.origin.x
                    && mouse.x < f.origin.x + f.size.width
                    && mouse.y >= f.origin.y
                    && mouse.y < f.origin.y + f.size.height
            })
        } else {
            ns.screen()
        }
        .or_else(|| NSScreen::mainScreen(mtm))?;
        let area = if capture {
            screen.frame()
        } else {
            screen.visibleFrame()
        };
        let width = if capture {
            area.size.width
        } else {
            ::shell::edge::style::edge_frame_width(
                area.size.width as f32,
                panel_open,
                ::shell::edge::style::SESSION_CARD_WIDTH,
                ::shell::edge::style::SIDE_PANEL_WIDTH,
            ) as f64
        };
        let x = if side == Side::Right {
            area.origin.x + area.size.width - width
        } else {
            area.origin.x
        };
        let next = CGRect::new(
            CGPoint::new(x, area.origin.y),
            CGSize::new(width, area.size.height),
        );
        // Screen frames and the sampled pointer share AppKit's global space.
        set_region(Region {
            x: x as f32,
            y: area.origin.y as f32,
            width: width as f32,
            height: area.size.height as f32,
        });
        if ns.frame() != next {
            // AppKit synchronously calls GPUI's resize callback. Run after
            // the current App borrow ends so it can update the viewport.
            on_next_turn(ns, move |ns| ns.setFrame_display(next, true));
        }
        Some((width as f32, area.size.height as f32))
    }

    pub fn show(window: &Window, visible: bool) {
        let _profile = ::shell::metrics::idle::detail("edge.native.visibility");
        if let Some(ns) = ns_window(window) {
            if visible && (!ns.isVisible() || ns.level() == CAPTURE_LEVEL) {
                ns.setIgnoresMouseEvents(false);
                ns.orderFrontRegardless();
            } else if !visible && ns.isVisible() {
                ns.orderOut(None);
                ns.setIgnoresMouseEvents(true);
            }
        }
    }

    thread_local! {
        static TEXT_ENTRY: std::cell::RefCell<TextEntry<objc2::rc::Retained<AnyObject>>> =
            const { std::cell::RefCell::new(TextEntry::new()) };
    }

    /// Keeps the app active while a text input in the edge has focus; see
    /// [`TextEntry`].
    pub fn text_entry(window: &Window, typing: bool, open: bool) {
        use objc2::{class, msg_send, sel};
        let _profile = ::shell::metrics::idle::detail("edge.native.text_entry");
        let step = TEXT_ENTRY.with(|entry| {
            entry
                .borrow_mut()
                .step_sampled(typing, open, crate::windowing::main_in_front(), || {
                    // A key nonactivating panel can make NSApp.isActive true
                    // while another app still owns the input method.
                    let workspace: *mut AnyObject =
                        unsafe { msg_send![class!(NSWorkspace), sharedWorkspace] };
                    let front: *mut AnyObject =
                        unsafe { msg_send![workspace, frontmostApplication] };
                    let front = unsafe { objc2::rc::Retained::retain(front) };
                    let active = front.as_ref().is_some_and(|front| {
                        let pid: i32 = unsafe { msg_send![&**front, processIdentifier] };
                        pid == std::process::id() as i32
                    });
                    (active, front.filter(|_| !active))
                })
        });
        match step {
            Some(EntryStep::Activate) => {
                // Activation brings the app's main and key windows forward.
                // Making the edge both keeps the main windows where they are.
                if let Some(ns) = ns_window(window) {
                    ns.makeMainWindow();
                }
                let current: *mut AnyObject =
                    unsafe { msg_send![class!(NSRunningApplication), currentApplication] };
                if let Some(current) = unsafe { current.as_ref() } {
                    let _: bool = unsafe {
                        msg_send![current, activateWithOptions: ACTIVATE_IGNORING_OTHER_APPS]
                    };
                }
            }
            Some(EntryStep::Return(previous)) => {
                let app: *mut AnyObject =
                    unsafe { msg_send![class!(NSApplication), sharedApplication] };
                if let Some(app) = unsafe { app.as_ref() } {
                    let yields: bool = unsafe {
                        msg_send![app, respondsToSelector: sel!(yieldActivationToApplication:)]
                    };
                    if yields {
                        let _: () =
                            unsafe { msg_send![app, yieldActivationToApplication: &*previous] };
                    }
                }
                let _: bool = unsafe { msg_send![&*previous, activateWithOptions: 0usize] };
            }
            None => {}
        }
    }

    /// NSApplicationActivateIgnoringOtherApps.
    const ACTIVATE_IGNORING_OTHER_APPS: usize = 1 << 1;

    pub fn drop_side(window: &Window) -> Side {
        let point = NSEvent::mouseLocation();
        let Some(screen) = ns_window(window).and_then(|window| window.screen()) else {
            return Side::default();
        };
        let frame = screen.frame();
        if point.x < frame.origin.x + frame.size.width / 2.0 {
            Side::Left
        } else {
            Side::Right
        }
    }
    pub fn take_pointer(window: &Window, take: bool) {
        let _profile = ::shell::metrics::idle::detail("edge.native.pointer");
        if let Some(ns) = ns_window(window) {
            if let Some(ignores) = pointer_policy_update(ns.ignoresMouseEvents(), take) {
                ns.setIgnoresMouseEvents(ignores);
            }
        }
    }
    pub fn local_cursor(window: &Window, global: (f32, f32)) -> Option<(f32, f32)> {
        let _profile = ::shell::metrics::idle::detail("edge.native.cursor");
        let ns = ns_window(window)?;
        let frame = ns.frame();
        let point = NSEvent::mouseLocation();
        let _ = global;
        Some((
            (point.x - frame.origin.x) as f32,
            (frame.origin.y + frame.size.height - point.y) as f32,
        ))
    }
    pub fn sample() -> Option<Sample> {
        let _profile = ::shell::metrics::idle::detail("edge.native.sample");
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGEventSourceFlagsState(state: i32) -> u64;
            fn CGEventSourceCounterForEventType(state: i32, kind: u32) -> u32;
            fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
            fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
        }
        let point = NSEvent::mouseLocation();
        let flags = unsafe { CGEventSourceFlagsState(0) };
        Some(Sample {
            cursor: (point.x as f32, point.y as f32),
            keys: KeyState {
                option: flags & (1 << 19) != 0,
                other_modifier: flags & ((1 << 17) | (1 << 18) | (1 << 20)) != 0,
                key_downs: unsafe { CGEventSourceCounterForEventType(0, 10) }.into(),
            },
            button: unsafe { CGEventSourceButtonState(0, 0) },
            escape: unsafe { CGEventSourceKeyState(0, 53) },
        })
    }
    /// Register an undecided client with macOS after ScreenCaptureKit
    /// refused access. Its result never overrides ScreenCaptureKit.
    pub fn request_screen_access_once() {
        static REQUEST: std::sync::Once = std::sync::Once::new();
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            fn CGRequestScreenCaptureAccess() -> bool;
        }
        REQUEST.call_once(|| unsafe {
            CGRequestScreenCaptureAccess();
        });
    }

    pub fn play_sound(name: &str) {
        let bytes: &[u8] = match name {
            "complete" => include_bytes!("../../../assets/edge-sounds/complete.wav"),
            "question" => include_bytes!("../../../assets/edge-sounds/question.wav"),
            "start" => include_bytes!("../../../assets/edge-sounds/record-start.wav"),
            "stop" => include_bytes!("../../../assets/edge-sounds/record-stop.wav"),
            _ => include_bytes!("../../../assets/edge-sounds/confirm.wav"),
        };
        thread_local! { static SOUNDS:std::cell::RefCell<std::collections::HashMap<String,Option<objc2::rc::Retained<objc2_app_kit::NSSound>>>>=std::cell::RefCell::new(std::collections::HashMap::new()); }
        SOUNDS.with(|sounds| {
            let mut sounds = sounds.borrow_mut();
            let sound = sounds.entry(name.into()).or_insert_with(|| {
                let data = objc2_foundation::NSData::with_bytes(bytes);
                unsafe {
                    objc2_app_kit::NSSound::initWithData(
                        objc2::msg_send![objc2::class!(NSSound), alloc],
                        &data,
                    )
                }
            });
            if let Some(sound) = sound {
                sound.stop();
                sound.play();
            }
        });
    }
}

#[cfg(target_os = "macos")]
pub use platform::*;

#[cfg(target_os = "linux")]
#[path = "native_linux.rs"]
mod platform;
#[cfg(target_os = "linux")]
pub use platform::*;

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
mod platform {
    use super::*;
    pub fn supported() -> bool {
        false
    }
    pub fn hide_window(_: &gpui::Window) -> bool {
        false
    }
    pub fn reveal_window(_: &gpui::Window) {}
    pub fn configure(_: &gpui::Window, _: bool) {}
    pub fn dock(_: &gpui::Window, _: Side, _: bool, _: bool) -> Option<(f32, f32)> {
        None
    }
    pub fn show(_: &gpui::Window, _: bool) {}
    pub fn take_pointer(_: &gpui::Window, _: bool) {}
    pub fn text_entry(_: &gpui::Window, _: bool, _: bool) {}
    pub fn set_layer(_: &gpui::Window, _: Layer) {}
    pub fn local_cursor(_: &gpui::Window, _: (f32, f32)) -> Option<(f32, f32)> {
        None
    }
    pub fn sample() -> Option<Sample> {
        None
    }
    pub fn play_sound(_: &str) {}
    pub fn drop_side(_: &gpui::Window) -> Side {
        Side::default()
    }
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub use platform::*;

#[cfg(test)]
mod text_entry_tests {
    use super::*;

    #[test]
    fn resting_edge_never_queries_the_frontmost_application() {
        let mut entry = TextEntry::<u32>::new();
        for _ in 0..1800 {
            assert_eq!(
                entry.step_sampled(false, false, false, || panic!("idle activation query")),
                None
            );
        }
        assert_eq!(
            entry.step_sampled(false, true, false, || panic!("expanded edge without input")),
            None
        );
    }

    #[test]
    fn sampled_activation_preserves_typing_return_and_main_window_ownership() {
        let mut entry = TextEntry::new();
        assert_eq!(
            entry.step_sampled(true, true, false, || (false, Some(7))),
            Some(EntryStep::Activate)
        );
        assert_eq!(entry.step_sampled(true, true, false, || (true, None)), None);
        assert_eq!(
            entry.step_sampled(false, false, false, || (true, None)),
            Some(EntryStep::Return(7))
        );
        assert_eq!(
            entry.step_sampled(false, false, false, || panic!("returned ownership")),
            None
        );
        assert_eq!(
            entry.step_sampled(true, true, false, || (false, Some(9))),
            Some(EntryStep::Activate)
        );
        assert_eq!(
            entry.step_sampled(false, false, false, || (false, Some(11))),
            None
        );
        assert!(entry.previous.is_none());
        assert_eq!(
            entry.step_sampled(true, true, false, || (false, Some(13))),
            Some(EntryStep::Activate)
        );
        assert_eq!(
            entry.step_sampled(true, true, true, || panic!("main window owns activation")),
            None
        );
        assert!(entry.previous.is_none());
    }

    #[test]
    fn typing_in_the_edge_activates_the_app_once_and_folding_returns_activation() {
        let mut entry = TextEntry::new();
        // Another app is active; the edge is open but nothing has focus.
        assert_eq!(
            entry.step(false, true, false, false, || Some("editor")),
            None
        );
        // The composer takes focus: activate, remembering the editor.
        assert_eq!(
            entry.step(true, true, false, false, || Some("editor")),
            Some(EntryStep::Activate)
        );
        // Until AppKit reports the activation, do not ask again.
        assert_eq!(entry.step(true, true, false, false, || None), None);
        assert_eq!(entry.step(true, true, true, false, || None), None);
        // Escape blurs the composer while the edge stays open: keep it active
        // so the edge's own keys still reach it.
        assert_eq!(entry.step(false, true, true, false, || None), None);
        // Folding the edge hands activation back, once.
        assert_eq!(
            entry.step(false, false, true, false, || None),
            Some(EntryStep::Return("editor"))
        );
        assert_eq!(entry.step(false, false, true, false, || None), None);
    }

    #[test]
    fn activation_the_user_moved_elsewhere_is_never_taken_back() {
        let mut entry = TextEntry::new();
        assert_eq!(
            entry.step(true, true, false, false, || Some("editor")),
            Some(EntryStep::Activate)
        );
        assert_eq!(entry.step(true, true, true, false, || None), None);
        // The user clicks into a chro main window, then the edge folds.
        assert_eq!(entry.step(false, true, true, true, || None), None);
        assert_eq!(entry.step(false, false, true, false, || None), None);

        assert_eq!(
            entry.step(true, true, false, false, || Some("editor")),
            Some(EntryStep::Activate)
        );
        assert_eq!(entry.step(true, true, true, false, || None), None);
        // The user clicks another app: the edge loses key, the app goes inactive.
        assert_eq!(entry.step(false, true, false, false, || None), None);
        assert_eq!(entry.step(false, false, false, false, || None), None);
    }

    #[test]
    fn typing_while_the_app_is_already_active_takes_nothing() {
        let mut entry = TextEntry::new();
        assert_eq!(entry.step(true, true, true, false, || Some("editor")), None);
        assert_eq!(
            entry.step(false, false, true, false, || Some("editor")),
            None
        );
    }

    #[test]
    fn a_refused_activation_is_retried_on_the_next_focus() {
        let mut entry = TextEntry::new();
        assert_eq!(
            entry.step(true, true, false, false, || Some("editor")),
            Some(EntryStep::Activate)
        );
        assert_eq!(entry.step(false, true, false, false, || None), None);
        assert_eq!(
            entry.step(true, true, false, false, || Some("editor")),
            Some(EntryStep::Activate)
        );
    }
}

#[cfg(test)]
mod pointer_policy_tests {
    use super::*;

    #[test]
    fn unchanged_edge_input_never_rewrites_the_native_pointer_policy() {
        let mut ignores = false;
        let mut writes = 0;
        for _ in 0..120 {
            if let Some(next) = pointer_policy_update(ignores, false) {
                ignores = next;
                writes += 1;
            }
        }
        assert_eq!(
            writes, 1,
            "idle input samples must not mutate the native window"
        );
        assert_eq!(pointer_policy_update(ignores, true), Some(false));
        assert_eq!(pointer_policy_update(false, true), None);
        // Query actual native state, so another owner changing it is respected.
        assert_eq!(pointer_policy_update(false, false), Some(true));
    }
}
