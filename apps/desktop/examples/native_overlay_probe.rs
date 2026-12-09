//! Isolated native host: no chro profile, backend, or single-instance lock.
//! Run with an empty directory argument; write one command to command.txt:
//! show, hide, native-focus, native-responder, native-click, gpui-focus,
//! second-webview, quit.
//! status.json records the actual AppKit responder and GPUI logical focus,
//! whether AppKit accepted the last native-responder request, whether the
//! window is key and whether the first web view's page saw a press.
//! The window never becomes key: the app runs as an accessory and opens its
//! window without focus, so it never takes the foreground of the Mac it runs
//! on, and native-click checks the first-click rule for a background window.
#[cfg(target_os = "macos")]
mod mac {
    use browser_view::{BrowserNativeView, NativeContentKind, NativeSurface, NativeSurfaceRequest};
    use gpui::{prelude::*, *};
    use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Duration};

    #[cfg(target_os = "macos")]
    fn native_window(window: &Window) -> *mut objc2::runtime::AnyObject {
        use objc2::msg_send;
        let raw_window_handle::RawWindowHandle::AppKit(handle) =
            raw_window_handle::HasWindowHandle::window_handle(window)
                .unwrap()
                .as_raw()
        else {
            panic!("AppKit required");
        };
        unsafe {
            msg_send![
                handle.ns_view.as_ptr().cast::<objc2::runtime::AnyObject>(),
                window
            ]
        }
    }

    #[cfg(target_os = "macos")]
    fn responder(window: &Window) -> serde_json::Value {
        use objc2::{msg_send, runtime::AnyObject};
        let raw_window_handle::RawWindowHandle::AppKit(handle) =
            raw_window_handle::HasWindowHandle::window_handle(window)
                .unwrap()
                .as_raw()
        else {
            unreachable!()
        };
        unsafe {
            let native = native_window(window);
            let first: *mut AnyObject = msg_send![native, firstResponder];
            let number: isize = msg_send![native, windowNumber];
            let key: objc2::runtime::Bool = msg_send![native, isKeyWindow];
            serde_json::json!({"window_key": key.as_bool(), "gpui_first_responder": first.cast::<std::ffi::c_void>() == handle.ns_view.as_ptr(),
            "responder_class": first.as_ref().map(|object|object.class().name().to_string_lossy().into_owned()), "window_number":number})
        }
    }

    /// Sends a left press over the first web view through the window's
    /// `sendEvent:`. The window is not key, so AppKit treats it as the first
    /// click into a background window and does not deliver it.
    #[cfg(target_os = "macos")]
    unsafe fn click_native(native: *mut objc2::runtime::AnyObject) {
        use objc2::{class, msg_send, runtime::AnyObject};
        // The probe's first WebView occupies x=40..720, y=90..390 in GPUI.
        unsafe {
            let number: isize = msg_send![native, windowNumber];
            let event: *mut AnyObject = msg_send![class!(NSEvent),
            mouseEventWithType: 1usize, location: objc2_foundation::NSPoint::new(100., 300.),
            modifierFlags: 0usize, timestamp: 0f64, windowNumber: number,
            context: std::ptr::null::<AnyObject>(), eventNumber: 1isize, clickCount: 1isize, pressure: 1f32];
            let _: () = msg_send![native, sendEvent: event];
        }
    }

    fn document_url(html: &str) -> String {
        use std::fmt::Write;
        let mut url = String::from("data:text/html,");
        for byte in html.bytes() {
            write!(&mut url, "%{byte:02X}").unwrap();
        }
        url
    }

    /// The first WKWebView in the window's view tree, depth first.
    #[cfg(target_os = "macos")]
    unsafe fn find_webview(view: *mut objc2::runtime::AnyObject) -> *mut objc2::runtime::AnyObject {
        use objc2::{
            class, msg_send,
            runtime::{AnyObject, Bool},
        };
        unsafe {
            let is_webview: Bool = msg_send![view, isKindOfClass: class!(WKWebView)];
            if is_webview.as_bool() {
                return view;
            }
            let children: *mut AnyObject = msg_send![view, subviews];
            let count: usize = msg_send![children, count];
            for index in 0..count {
                let child: *mut AnyObject = msg_send![children, objectAtIndex: index];
                let found = find_webview(child);
                if !found.is_null() {
                    return found;
                }
            }
            std::ptr::null_mut()
        }
    }

    /// Asks AppKit to make the window's WKWebView first responder, as a page
    /// script or other platform code would, and says whether it accepted.
    #[cfg(target_os = "macos")]
    unsafe fn focus_native_child(native: *mut objc2::runtime::AnyObject) -> bool {
        use objc2::{
            msg_send,
            runtime::{AnyObject, Bool},
        };
        unsafe {
            let content: *mut AnyObject = msg_send![native, contentView];
            let webview = find_webview(content);
            assert!(!webview.is_null(), "the window shows a WKWebView");
            let accepted: Bool = msg_send![native, makeFirstResponder: webview];
            accepted.as_bool()
        }
    }

    struct Probe {
        native: Rc<RefCell<BrowserNativeView>>,
        second: Rc<RefCell<BrowserNativeView>>,
        focus: FocusHandle,
        overlay: bool,
        mount_second: bool,
        /// Whether the first web view's page saw a pointer press.
        page_pressed: bool,
    }
    impl Render for Probe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let native = self.native.clone();
            let second = self.second.clone();
            div().size_full().relative().bg(rgb(0x182333)).text_color(rgb(0xffffff))
            .track_focus(&self.focus)
            .child(div().p_4().child("Chro native overlay probe — isolated host"))
            .child(div().absolute().left(px(40.)).top(px(90.)).w(px(680.)).h(px(300.)).child(
                NativeSurface::new(native, NativeSurfaceRequest::new(
                    NativeContentKind::Browser,
                    document_url("<html><body style='background:#d8e8f8;font:24px sans-serif;padding:32px'><h2>WKWebView document</h2><input placeholder='Native keyboard input' style='font:24px sans-serif'><p>Native view stays visible below the GPUI menu.</p></body></html>"),
                )),
            ))
            .when(self.mount_second, |root| root.child(div().absolute().left(px(420.)).top(px(300.)).w(px(300.)).h(px(140.)).child(
                NativeSurface::new(second, NativeSurfaceRequest::new(
                    NativeContentKind::Browser,
                    document_url("<body style='background:#f4d7bc;font:22px sans-serif'>Second WKWebView</body>"),
                )),
            )))
            .when(self.overlay, |root| root.child(deferred(
                div().id("probe-menu").absolute().left(px(200.)).top(px(180.))
                    .w(px(340.)).h(px(180.)).p_4().bg(rgb(0x168360)).rounded_lg()
                    .child("GPUI popup above both WebViews")
                    .child(div().mt_4().child("Native content remains visible around this menu."))
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| window.focus(&this.focus, cx))),
            )))
        }
    }

    // Unlike the normal desktop startup, this isolated host does not load
    // WebKit transitively. Retain the framework only in this probe.
    #[cfg(target_os = "macos")]
    fn retain_webkit_framework() {
        #[link(name = "WebKit", kind = "framework")]
        unsafe extern "C" {
            #[link_name = "OBJC_CLASS_$_WKWebView"]
            static WK_WEB_VIEW_CLASS: u8;
        }
        // SAFETY: the framework owns this process-lifetime Objective-C class.
        std::hint::black_box(unsafe { &WK_WEB_VIEW_CLASS });
    }

    pub fn run() {
        retain_webkit_framework();
        let directory = PathBuf::from(
            std::env::args()
                .nth(1)
                .expect("isolated directory argument"),
        );
        std::fs::create_dir_all(&directory).unwrap();
        gpui_platform::application().run(move |cx| {
        // Accessory policy and focus:false leave the user's foreground app alone.
        unsafe {
            use objc2::{class, msg_send, runtime::{AnyObject, Bool}};
            let app: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
            let _: Bool = msg_send![app, setActivationPolicy: 1isize];
        }
        let root = cx.open_window(WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(point(px(80.), px(80.)), size(px(760.),px(500.))))),
            titlebar: None, focus: false, ..Default::default()
        }, |window, cx| {
            window.set_window_title("Chro native overlay probe");
            cx.new(|cx| Probe { native: Default::default(), second: Default::default(), focus: cx.focus_handle(), overlay:false, mount_second:false, page_pressed:false })
        }).unwrap();
        cx.spawn(async move |cx| {
            let mut previous = String::new();
            // Whether AppKit accepted the last native-responder request.
            let mut responder_accepted = None;
            loop {
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let command = std::fs::read_to_string(directory.join("command.txt")).unwrap_or_default();
                let changed = command != previous;
                if changed && command.trim() == "quit" { cx.update(|cx| cx.quit()); break; }
                if changed && command.trim() == "native-responder" {
                    let native = root.update(cx, |_,window,_|native_window(window)).unwrap();
                    responder_accepted = Some(unsafe { focus_native_child(native) });
                }
                if changed && command.trim() == "native-click" {
                    let native = root.update(cx, |_,window,_|native_window(window)).unwrap();
                    // Run outside App/Window update so the platform event can
                    // synchronously enter GPUI's normal input pipeline.
                    unsafe { click_native(native); }
                }
                let status = root.update(cx, |this, window, cx| {
                    if changed {
                        match command.trim() {
                            "show" => this.overlay = true,
                            "hide" => this.overlay = false,
                            "native-focus" => this.native.borrow().focus(window, cx).unwrap(),
                            "gpui-focus" => window.focus(&this.focus, cx),
                            "second-webview" => this.mount_second = true,
                            _ => {}
                        }
                        cx.notify();
                    }
                    this.page_pressed |= this.native.borrow().take_focus_request();
                    serde_json::json!({"command":command.trim(), "page_pressed":this.page_pressed,"overlay":this.overlay,
                        "native_visible":this.native.borrow().is_visible(),
                        "native_visible_region":this.native.borrow().visible_region(window).map(|region| region.iter()
                            .map(|bounds| [f32::from(bounds.origin.x), f32::from(bounds.origin.y),
                                f32::from(bounds.size.width), f32::from(bounds.size.height)]).collect::<Vec<_>>()), "second_visible":this.second.borrow().is_visible(),
                        "gpui_logical_focus":this.focus.is_focused(window), "responder_accepted":responder_accepted,
                        "platform":responder(window)})
                }).unwrap();
                let temporary = directory.join("status.tmp");
                std::fs::write(&temporary, status.to_string()).unwrap();
                std::fs::rename(temporary,directory.join("status.json")).unwrap();
                previous = command;
            }
        }).detach();
    });
    }
}
#[cfg(target_os = "macos")]
fn main() {
    mac::run();
}
#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("native overlay probe requires macOS");
}
