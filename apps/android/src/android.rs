//! The JNI boundary with `MainActivity`: the surface, frames, touches, the
//! text field, the system bars and Back come in; the keyboard and the
//! notifications go out through the activity's static methods.
use crate::notices::Notices;
use crate::phone::{install_theme, Device, Insets, Phone, Saved};
use crate::platform::{Android, Host};
use gpui::{AppContext, Application, ApplicationHandle, Entity, TouchPhase, WindowOptions};
use jni::{
    objects::{GlobalRef, JClass, JObject, JString, JValue},
    JNIEnv, JavaVM,
};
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

/// The activity's static methods, called on its UI thread.
struct Activity {
    vm: JavaVM,
    class: GlobalRef,
}

impl Activity {
    fn call(
        &self,
        name: &str,
        signature: &str,
        args: impl for<'local> FnOnce(&mut JNIEnv<'local>) -> Vec<JObjectArg<'local>>,
    ) {
        let Ok(mut env) = self.vm.get_env() else {
            return;
        };
        let owned = args(&mut env);
        let values: Vec<JValue> = owned.iter().map(JObjectArg::value).collect();
        let class: &JClass = self.class.as_obj().into();
        if env
            .call_static_method(class, name, signature, &values)
            .is_err()
        {
            let _ = env.exception_describe();
            let _ = env.exception_clear();
            report(&format!("MainActivity.{name} failed"));
        }
    }
}

/// A JNI argument that keeps its local reference alive for the call.
enum JObjectArg<'a> {
    Object(JObject<'a>),
    Int(i32),
    Long(i64),
}

impl JObjectArg<'_> {
    fn value(&self) -> JValue<'_, '_> {
        match self {
            Self::Object(object) => JValue::Object(object),
            Self::Int(value) => JValue::Int(*value),
            Self::Long(value) => JValue::Long(*value),
        }
    }
}

fn string<'a>(env: &mut JNIEnv<'a>, text: &str) -> JObjectArg<'a> {
    JObjectArg::Object(
        env.new_string(text)
            .map_or_else(|_| JObject::null(), JObject::from),
    )
}

fn strings<'a>(env: &mut JNIEnv<'a>, texts: &[String]) -> JObjectArg<'a> {
    let Ok(array) = env.new_object_array(texts.len() as i32, "java/lang/String", JObject::null())
    else {
        return JObjectArg::Object(JObject::null());
    };
    for (n, text) in texts.iter().enumerate() {
        if let Ok(value) = env.new_string(text) {
            let _ = env.set_object_array_element(&array, n as i32, value);
        }
    }
    JObjectArg::Object(JObject::from(array))
}

const STRING: &str = "Ljava/lang/String;";

impl Device for Activity {
    fn edit(&self, text: &str) {
        let text = text.to_owned();
        self.call("edit", &format!("({STRING})V"), |env| {
            vec![string(env, &text)]
        });
    }

    fn dismiss_keyboard(&self) {
        self.call("dismissKeyboard", "()V", |_| Vec::new());
    }

    fn publish(&self, notices: &Notices) {
        self.call("beginNotices", "()V", |_| Vec::new());
        for p in &notices.progress {
            self.call(
                "postProgress",
                &format!("({STRING}{STRING}{STRING}{STRING}{STRING}II)V"),
                |env| {
                    vec![
                        string(env, &p.session_id),
                        string(env, &p.session_title),
                        string(env, &p.title),
                        string(env, &p.text),
                        string(env, &p.chip),
                        JObjectArg::Int(p.done as i32),
                        JObjectArg::Int(p.total as i32),
                    ]
                },
            );
        }
        for q in &notices.questions {
            self.call(
                "postQuestion",
                &format!("({STRING}{STRING}{STRING}{STRING}[{STRING}J)V"),
                |env| {
                    vec![
                        string(env, &q.session_id),
                        string(env, &q.title),
                        string(env, &q.heading),
                        string(env, &q.question),
                        strings(env, &q.choices),
                        JObjectArg::Long(q.timeout_at.timestamp_millis()),
                    ]
                },
            );
        }
        for r in &notices.results {
            self.call(
                "postResult",
                &format!("({STRING}{STRING}{STRING}J)V"),
                |env| {
                    vec![
                        string(env, &r.session_id),
                        string(env, &r.title),
                        string(env, &r.text),
                        JObjectArg::Long(r.at.timestamp_millis()),
                    ]
                },
            );
        }
        self.call("endNotices", "()V", |_| Vec::new());
    }
}

struct Running {
    view: Entity<Phone>,
    app: ApplicationHandle,
    host: Rc<Host>,
}

/// Something the system asked for before the view existed.
enum Pending {
    Answer(String, String),
    Open(String),
}

// Only touched on Android's UI thread. A surface loss destroys GPU resources
// before the Java callback returns; the workspace and navigation are kept.
#[expect(clippy::missing_const_for_thread_local)]
mod state {
    use super::*;
    thread_local! {
        pub(super) static RUNNING: RefCell<Option<Running>> = const { RefCell::new(None) };
        pub(super) static SAVED: RefCell<Option<Saved>> = const { RefCell::new(None) };
        pub(super) static PENDING: RefCell<Vec<Pending>> = const { RefCell::new(Vec::new()) };
    }
}
use state::{PENDING, RUNNING, SAVED};

fn with_phone<R>(f: impl FnOnce(&mut Phone, &mut gpui::Context<Phone>) -> R) -> Option<R> {
    RUNNING.with_borrow(|running| {
        let running = running.as_ref()?;
        Some(running.app.update(|cx| running.view.update(cx, f)))
    })
}

fn apply(pending: Pending) {
    let applied = with_phone(|phone, cx| match &pending {
        Pending::Answer(session, reply) => phone.answer(session, reply, cx),
        Pending::Open(session) => phone.open(session, cx),
    });
    if applied.is_none() {
        PENDING.with_borrow_mut(|queue| queue.push(pending));
    }
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_attach(
    env: JNIEnv,
    class: JClass,
    surface: JObject,
    w: i32,
    h: i32,
    scale: f32,
) -> jni::sys::jboolean {
    if w <= 0 || h <= 0 || !scale.is_finite() || scale <= 0.0 {
        return 0;
    }
    if RUNNING.with_borrow(Option::is_some) {
        RUNNING.with_borrow(|running| {
            if let Some(running) = running {
                running.host.resize(w, h);
            }
        });
        return 1;
    }
    if log::set_logger(&GraphicsLog).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
    std::panic::set_hook(Box::new(|info| report(&format!("{info}"))));
    let (Ok(vm), Ok(class)) = (env.get_java_vm(), env.new_global_ref(class)) else {
        return 0;
    };
    let device: Rc<dyn Device> = Rc::new(Activity { vm, class });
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
    let saved = SAVED
        .take()
        .unwrap_or_else(|| Saved::fresh(chrono::Utc::now()));
    let root = Rc::new(RefCell::new(None));
    let output = root.clone();
    let app = Application::with_platform(Rc::new(Android(host.clone())))
        .with_assets(crate::assets::Assets)
        .run_embedded(move |cx| {
            install_theme(cx);
            let result = cx.open_window(WindowOptions::default(), |_, cx| {
                let view = cx.new(|cx| Phone::new(device, saved, cx));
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
    for pending in PENDING.take() {
        apply(pending);
    }
    1
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_detach(_: JNIEnv, _: JClass) {
    if let Some(saved) = with_phone(|phone, _| phone.save()) {
        SAVED.replace(Some(saved));
    }
    RUNNING.take();
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_frame(_: JNIEnv, _: JClass) {
    RUNNING.with_borrow(|running| {
        if let Some(running) = running {
            running.host.tick();
        }
    });
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_active(
    _: JNIEnv,
    _: JClass,
    active: jni::sys::jboolean,
) {
    RUNNING.with_borrow(|running| {
        if let Some(running) = running {
            running.host.set_active(active != 0);
        }
    });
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
    RUNNING.with_borrow(|running| {
        if let Some(running) = running {
            running.host.touch(pointer, phase, x, y);
        }
    });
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
    let text: String = text.into();
    with_phone(|phone, cx| phone.typed(text, composing != 0, cx));
}

/// The system bars and the keyboard, in physical pixels.
#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_insets(
    _: JNIEnv,
    _: JClass,
    top: f32,
    bottom: f32,
    keyboard: f32,
    scale: f32,
) {
    if !scale.is_finite() || scale <= 0.0 {
        return;
    }
    let insets = Insets {
        top: top / scale,
        bottom: bottom / scale,
        keyboard: keyboard / scale,
    };
    with_phone(|phone, cx| phone.set_insets(insets, cx));
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_back(_: JNIEnv, _: JClass) -> jni::sys::jboolean {
    with_phone(|phone, cx| phone.back(cx))
        .unwrap_or(false)
        .into()
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_answer(
    mut env: JNIEnv,
    _: JClass,
    session: JString,
    reply: JString,
) {
    let (Ok(session), Ok(reply)) = (env.get_string(&session), env.get_string(&reply)) else {
        return;
    };
    apply(Pending::Answer(session.into(), reply.into()));
}

#[no_mangle]
extern "system" fn Java_ai_chro_lab_MainActivity_openSession(
    mut env: JNIEnv,
    _: JClass,
    session: JString,
) {
    let Ok(session) = env.get_string(&session) else {
        return;
    };
    apply(Pending::Open(session.into()));
}
