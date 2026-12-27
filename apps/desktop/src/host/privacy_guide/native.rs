//! macOS integration for the privacy guide: reading on-screen window bounds
//! (readable without Screen Recording permission), locating System Settings,
//! extracting the Chro app bundle and its icon, initiating a Finder-style
//! bundle drag, and managing the floating guide panel window.

use std::cell::OnceCell;
use std::ffi::c_void;
use std::path::PathBuf;

use gpui::{App, Window};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{define_class, msg_send, AnyThread, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSApplication, NSBitmapImageFileType, NSBitmapImageRep, NSDragOperation, NSDraggingContext,
    NSDraggingItem, NSDraggingSession, NSDraggingSource, NSFloatingWindowLevel,
    NSRunningApplication, NSScreen, NSView, NSWindow, NSWindowAnimationBehavior,
    NSWindowCollectionBehavior, NSWindowStyleMask, NSWorkspace,
};
use objc2_foundation::{NSArray, NSBundle, NSDictionary, NSPoint, NSRect, NSSize, NSString};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::model::{frontmost_settings_window, Display, Observation, Rect, ScreenWindow};

const SETTINGS_BUNDLE_ID: &str = "com.apple.systempreferences";
const LIST_ON_SCREEN_ONLY: u32 = 1 << 0;
const LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
const CF_NUMBER_FLOAT64_TYPE: isize = 6;

#[repr(C)]
#[derive(Default)]
struct CGRect {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
    fn CFGetTypeID(cf: *const c_void) -> usize;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
    fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(number: *const c_void, the_type: isize, value_ptr: *mut c_void) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const c_void;
    fn CGRectMakeWithDictionaryRepresentation(dict: *const c_void, rect: *mut CGRect) -> bool;
}

struct CfOwned(*const c_void);

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

/// The app's bundle when running from one: only a `.app` bundle can be
/// dropped onto a System Settings privacy list.
pub fn app_bundle() -> Option<PathBuf> {
    let path = PathBuf::from(NSBundle::mainBundle().bundlePath().to_string());
    (path.extension()? == "app").then_some(path)
}

/// Where System Settings is now. Thread-safe: runs off the main thread.
pub fn observe() -> Observation {
    let pids = settings_pids();
    let settings_window = if pids.is_empty() {
        None
    } else {
        frontmost_settings_window(&screen_windows(), &pids)
    };
    Observation {
        settings_running: !pids.is_empty(),
        settings_window,
    }
}

fn settings_pids() -> Vec<i32> {
    NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        SETTINGS_BUNDLE_ID,
    ))
    .iter()
    .map(|app| {
        // SAFETY: plain getter on NSRunningApplication.
        let pid: i32 = unsafe { msg_send![&app, processIdentifier] };
        pid
    })
    .collect()
}

fn screen_windows() -> Vec<ScreenWindow> {
    let raw = CfOwned(unsafe {
        CGWindowListCopyWindowInfo(LIST_ON_SCREEN_ONLY | LIST_EXCLUDE_DESKTOP_ELEMENTS, 0)
    });
    if raw.0.is_null() {
        return Vec::new();
    }
    let count = unsafe { CFArrayGetCount(raw.0) };
    let dict_type = unsafe { CFDictionaryGetTypeID() };
    let number_type = unsafe { CFNumberGetTypeID() };
    let key_pid = NSString::from_str("kCGWindowOwnerPID");
    let key_layer = NSString::from_str("kCGWindowLayer");
    let key_bounds = NSString::from_str("kCGWindowBounds");
    let key_alpha = NSString::from_str("kCGWindowAlpha");

    let mut windows = Vec::with_capacity(count.max(0) as usize);
    for idx in 0..count {
        let entry = unsafe { CFArrayGetValueAtIndex(raw.0, idx) };
        if entry.is_null() || unsafe { CFGetTypeID(entry) } != dict_type {
            continue;
        }
        let Some(pid) = cf_number(entry, &key_pid, number_type) else {
            continue;
        };
        let Some(layer) = cf_number(entry, &key_layer, number_type) else {
            continue;
        };
        let bounds_dict = unsafe {
            CFDictionaryGetValue(entry, (&*key_bounds as *const NSString).cast::<c_void>())
        };
        if bounds_dict.is_null() || unsafe { CFGetTypeID(bounds_dict) } != dict_type {
            continue;
        }
        let mut rect = CGRect::default();
        if !unsafe { CGRectMakeWithDictionaryRepresentation(bounds_dict, &mut rect) } {
            continue;
        }
        let alpha = cf_number(entry, &key_alpha, number_type).unwrap_or(1.0);
        windows.push(ScreenWindow {
            pid: pid as i32,
            layer: layer as i32,
            bounds: Rect::new(rect.x, rect.y, rect.width, rect.height),
            alpha,
        });
    }
    windows
}

fn cf_number(dict: *const c_void, key: &NSString, number_type: usize) -> Option<f64> {
    let value = unsafe { CFDictionaryGetValue(dict, (key as *const NSString).cast::<c_void>()) };
    if value.is_null() || unsafe { CFGetTypeID(value) } != number_type {
        return None;
    }
    let mut out = 0.0_f64;
    let ok = unsafe {
        CFNumberGetValue(
            value,
            CF_NUMBER_FLOAT64_TYPE,
            (&mut out as *mut f64).cast::<c_void>(),
        )
    };
    ok.then_some(out)
}

/// The app's icon as PNG, picking the representation closest above `pixels`.
pub fn app_icon_png(pixels: isize) -> Option<Vec<u8>> {
    let bundle = app_bundle()?;
    let icon =
        NSWorkspace::sharedWorkspace().iconForFile(&NSString::from_str(&bundle.to_string_lossy()));
    let tiff = icon.TIFFRepresentation()?;
    let reps = NSBitmapImageRep::imageRepsWithData(&tiff);
    let rep = reps
        .iter()
        .filter(|rep| rep.pixelsWide() >= pixels)
        .min_by_key(|rep| rep.pixelsWide())
        .or_else(|| reps.iter().max_by_key(|rep| rep.pixelsWide()))?;
    let bitmap = rep.downcast::<NSBitmapImageRep>().ok()?;
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(png.to_vec())
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ChroAppBundleDragSource"]
    struct AppBundleDragSource;

    unsafe impl NSObjectProtocol for AppBundleDragSource {}

    unsafe impl NSDraggingSource for AppBundleDragSource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        fn source_operation_mask(
            &self,
            _session: &NSDraggingSession,
            context: NSDraggingContext,
        ) -> NSDragOperation {
            // Only other apps accept the bundle; dropping inside Chro does nothing.
            if context == NSDraggingContext::OutsideApplication {
                NSDragOperation::Copy
            } else {
                NSDragOperation::None
            }
        }
    }
);

impl AppBundleDragSource {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        unsafe { msg_send![Self::alloc(mtm), init] }
    }

    /// One source retained for every drag (AppKit does not promise to retain it).
    fn shared(mtm: MainThreadMarker) -> Retained<Self> {
        thread_local! {
            static SOURCE: OnceCell<Retained<AppBundleDragSource>> = const { OnceCell::new() };
        }
        SOURCE.with(|source| source.get_or_init(|| Self::new(mtm)).clone())
    }
}

const DRAG_ICON_SIZE: f64 = 48.0;

/// Starts dragging the app bundle like Finder, using the current mouse event
/// in `window`. AppKit drives the drag session from here on.
pub fn begin_app_drag(window: &Window) {
    let (Some(mtm), Some(bundle)) = (MainThreadMarker::new(), app_bundle()) else {
        return;
    };
    let Some(view) = content_view(window) else {
        return;
    };
    let Some(event) = NSApplication::sharedApplication(mtm).currentEvent() else {
        return;
    };
    let path = NSString::from_str(&bundle.to_string_lossy());
    let url = NSBundle::mainBundle().bundleURL();
    let item = NSDraggingItem::initWithPasteboardWriter(
        NSDraggingItem::alloc(),
        ProtocolObject::from_ref(&*url),
    );
    let icon = NSWorkspace::sharedWorkspace().iconForFile(&path);
    let at = view.convertPoint_fromView(event.locationInWindow(), None);
    let frame = NSRect::new(
        NSPoint::new(at.x - DRAG_ICON_SIZE / 2.0, at.y - DRAG_ICON_SIZE / 2.0),
        NSSize::new(DRAG_ICON_SIZE, DRAG_ICON_SIZE),
    );
    unsafe { item.setDraggingFrame_contents(frame, Some(&icon)) };
    let source = AppBundleDragSource::shared(mtm);
    view.beginDraggingSessionWithItems_event_source(
        &NSArray::from_retained_slice(&[item]),
        &event,
        ProtocolObject::from_ref(&*source),
    );
}

fn content_view(window: &Window) -> Option<Retained<NSView>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: GPUI's AppKit handle points at the window's live content view.
    let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    Some(view.retain())
}

fn ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    content_view(window)?.window()
}

fn primary_height(mtm: MainThreadMarker) -> f64 {
    NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |screen| screen.frame().size.height)
}

fn to_rect(frame: NSRect, primary: f64) -> Rect {
    Rect::new(
        frame.origin.x,
        primary - frame.origin.y - frame.size.height,
        frame.size.width,
        frame.size.height,
    )
}

fn to_frame(rect: Rect, primary: f64) -> NSRect {
    NSRect::new(
        NSPoint::new(rect.x, primary - rect.y - rect.height),
        NSSize::new(rect.width, rect.height),
    )
}

/// Every display in screen points (origin at primary top-left, y down).
pub fn displays() -> Vec<Display> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let primary = primary_height(mtm);
    NSScreen::screens(mtm)
        .iter()
        .map(|screen| Display {
            bounds: to_rect(screen.frame(), primary),
            work_area: to_rect(screen.visibleFrame(), primary),
        })
        .collect()
}

fn later(window: &Window, cx: &App, change: impl FnOnce(&NSWindow) + 'static) {
    if let Some(native) = ns_window(window) {
        cx.foreground_executor()
            .spawn(async move { change(&native) })
            .detach();
    }
}

/// Configures the borderless non-activating floating panel on the main
/// thread's next turn so AppKit resize callbacks never re-enter GPUI borrows.
pub fn configure_panel(window: &Window, cx: &App) {
    later(window, cx, |native| {
        native.setHasShadow(false);
        native.setStyleMask(native.styleMask() & !NSWindowStyleMask::Titled);
        native.setAnimationBehavior(NSWindowAnimationBehavior::None);
        native.setTitlebarSeparatorStyle(objc2_app_kit::NSTitlebarSeparatorStyle::None);
        native.setOpaque(false);
        native.setLevel(NSFloatingWindowLevel);
        native.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::FullScreenAuxiliary
                | NSWindowCollectionBehavior::Transient,
        );
        native.setExcludedFromWindowsMenu(true);
        native.setHidesOnDeactivate(false);
    });
}

pub fn set_frame(window: &Window, rect: Rect, cx: &App) {
    later(window, cx, move |native| {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        native.setFrame_display(to_frame(rect, primary_height(mtm)), false);
    });
}

pub fn show_inactive(window: &Window, cx: &App) {
    later(window, cx, |native| native.orderFrontRegardless());
}

pub fn hide(window: &Window, cx: &App) {
    later(window, cx, |native| native.orderOut(None));
}
