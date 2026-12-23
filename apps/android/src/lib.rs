//! A local GPUI device probe. No desktop credentials, network or user data.
#![cfg(target_os = "android")]
mod platform;
mod preview;

use gpui::{AppContext, Application, ApplicationHandle, Entity, TouchPhase, WindowOptions};
use jni::{
    objects::{JClass, JObject, JString},
    JNIEnv,
};
use platform::{Android, Host};
use preview::Preview;
use std::{
    cell::RefCell,
    ffi::{c_void, CString},
    ptr::NonNull,
    rc::Rc,
};

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_fromSurface(
        env: *mut jni::sys::JNIEnv,
        surface: jni::sys::jobject,
    ) -> *mut c_void;
}
#[link(name = "log")]
extern "C" {
    fn __android_log_write(
        priority: i32,
        tag: *const std::ffi::c_char,
        text: *const std::ffi::c_char,
    ) -> i32;
}

fn report(message: &str) {
    if let Ok(text) = CString::new(message) {
        unsafe {
            __android_log_write(6, c"ChroGPUI".as_ptr(), text.as_ptr());
        }
    }
}

struct GraphicsLog;
impl log::Log for GraphicsLog {
    fn enabled(&self, meta: &log::Metadata<'_>) -> bool {
        meta.target().starts_with("gpui_wgpu") && meta.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            report(&format!("{} {}", record.level(), record.args()));
        }
    }
    fn flush(&self) {}
}

struct Running {
    view: Entity<Preview>,
    app: ApplicationHandle,
    host: Rc<Host>,
}

// Only called on Android's UI thread. A surface loss destroys GPU resources
// before the Java callback returns. The Activity still owns the draft.
// The pinned Android toolchain flags the macro expansion even with a const initializer.
#[expect(clippy::missing_const_for_thread_local)]
mod state {
    use super::*;
    thread_local! {
        pub(super) static RUNNING: RefCell<Option<Running>> = const { RefCell::new(None) };
    }
}
use state::RUNNING;

fn with_app(f: impl FnOnce(&Running)) {
    RUNNING.with_borrow(|running| {
        if let Some(running) = running {
            f(running);
        }
    });
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_attach(
    env: JNIEnv,
    _: JClass,
    surface: JObject,
    w: i32,
    h: i32,
    scale: f32,
    japanese: jni::sys::jboolean,
    offset: f32,
) -> jni::sys::jboolean {
    if w <= 0 || h <= 0 || !scale.is_finite() || scale <= 0.0 {
        return 0;
    }
    if RUNNING.with_borrow(Option::is_some) {
        with_app(|app| app.host.resize(w, h));
        return 1;
    }
    if log::set_logger(&GraphicsLog).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    std::panic::set_hook(Box::new(|info| report(&format!("{info}"))));
    // SAFETY: the native reference belongs to Host even when initialization fails.
    let Some(ptr) =
        NonNull::new(unsafe { ANativeWindow_fromSurface(env.get_raw(), surface.as_raw()) })
    else {
        return 0;
    };
    let host = match unsafe { Host::new(ptr, w, h, scale) } {
        Ok(host) => host,
        Err(error) => {
            report(&format!("GPU initialization: {error:#}"));
            return 0;
        }
    };
    let root = Rc::new(RefCell::new(None));
    let output = root.clone();
    let app = Application::with_platform(Rc::new(Android(host.clone())))
        .with_assets(ios::ui::Assets)
        .run_embedded(move |cx| {
            ios::theme::Theme::install(ios::theme::Appearance::Light, cx);
            let result = cx.open_window(WindowOptions::default(), |_, cx| {
                let view = cx.new(|_| Preview::new(japanese != 0, offset));
                output.replace(Some(view.clone()));
                view
            });
            if let Err(error) = result {
                output.take();
                report(&format!("GPUI window: {error:#}"));
            }
        });
    let Some(view) = root.take() else {
        return 0;
    };
    RUNNING.replace(Some(Running { view, app, host }));
    1
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_scrollOffset(_: JNIEnv, _: JClass) -> f32 {
    RUNNING.with_borrow(|app| {
        app.as_ref().map_or(0., |running| {
            running
                .app
                .update(|cx| running.view.read(cx).history.offset().y.into())
        })
    })
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_isJapanese(
    _: JNIEnv,
    _: JClass,
) -> jni::sys::jboolean {
    RUNNING.with_borrow(|app| {
        app.as_ref().map_or(1, |running| {
            running
                .app
                .update(|cx| running.view.read(cx).japanese.into())
        })
    })
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_detach(_: JNIEnv, _: JClass) {
    RUNNING.take();
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_frame(_: JNIEnv, _: JClass) {
    with_app(|running| running.host.tick());
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_active(
    _: JNIEnv,
    _: JClass,
    active: jni::sys::jboolean,
) {
    with_app(|running| running.host.set_active(active != 0));
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_touch(
    _: JNIEnv,
    _: JClass,
    pointer: i32,
    action: i32,
    x: f32,
    y: f32,
) {
    let phase = match action {
        0 | 5 => TouchPhase::Started,
        1 | 6 => TouchPhase::Ended,
        2 => TouchPhase::Moved,
        3 => TouchPhase::Cancelled,
        _ => return,
    };
    with_app(|running| running.host.touch(pointer, phase, x, y));
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_draft(
    mut env: JNIEnv,
    _: JClass,
    value: JString,
    composing: jni::sys::jboolean,
) {
    let Ok(text) = env.get_string(&value) else {
        return;
    };
    with_app(|running| {
        running.app.update(|cx| {
            running.view.update(cx, |view, cx| {
                view.draft = text.into();
                view.composing = composing != 0;
                cx.notify();
            })
        })
    });
}
