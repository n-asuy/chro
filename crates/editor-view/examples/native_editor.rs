//! Owned-window harness for the production editor body. The local IPC endpoint exposes
//! command acknowledgements and model snapshots, not physical paint timings.

use editor_api::EditorSurface;
use editor_view::native::NativeMarkdownEditor;
use futures::{
    channel::mpsc::{unbounded, UnboundedReceiver},
    StreamExt,
};
use gpui::{prelude::*, *};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    sync::mpsc,
    time::Instant,
};

#[cfg(target_os = "macos")]
fn accessory_application() {
    use objc2::{
        class, msg_send,
        runtime::{AnyObject, Bool},
    };
    // SAFETY: the host configures its own application on the AppKit main thread.
    unsafe {
        let application: *mut AnyObject = msg_send![class!(NSApplication), sharedApplication];
        let accepted: Bool = msg_send![application, setActivationPolicy: 1isize];
        assert!(accepted.as_bool(), "set accessory activation policy");
    }
}

#[cfg(target_os = "macos")]
fn native_host_window(window: &Window) -> *mut objc2::runtime::AnyObject {
    use objc2::{msg_send, runtime::AnyObject};
    let handle = raw_window_handle::HasWindowHandle::window_handle(window)
        .expect("owned platform window handle");
    let raw_window_handle::RawWindowHandle::AppKit(handle) = handle.as_raw() else {
        panic!("expected an AppKit window");
    };
    // SAFETY: the borrowed native view belongs to this live GPUI window.
    unsafe { msg_send![handle.ns_view.as_ptr().cast::<AnyObject>(), window] }
}

#[cfg(target_os = "macos")]
fn isolate_platform_input(window: &Window, cx: &App) {
    use objc2::{
        class, msg_send,
        rc::Retained,
        runtime::{AnyClass, AnyObject, Bool, ClassBuilder, Sel},
        sel,
    };
    use objc2_foundation::{NSPoint, NSRect};
    use std::sync::OnceLock;

    extern "C" fn refuses_key(_: &AnyObject, _: Sel) -> Bool {
        Bool::NO
    }
    extern "C" fn unconstrained_frame(
        _: &AnyObject,
        _: Sel,
        proposed: NSRect,
        _: *mut AnyObject,
    ) -> NSRect {
        proposed
    }

    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    // SAFETY: the subclass adds no storage to the owned window. Its methods
    // only reject OS focus and preserve requested coordinates, never painting.
    let native = unsafe {
        let native = native_host_window(window);
        assert!(!native.is_null());
        let subclass = CLASS.get_or_init(|| {
            let mut builder = ClassBuilder::new(c"NativeMeasurementPanel", (&*native).class())
                .expect("register isolated panel class");
            builder.add_method(
                sel!(canBecomeKeyWindow),
                refuses_key as extern "C" fn(_, _) -> _,
            );
            builder.add_method(
                sel!(canBecomeMainWindow),
                refuses_key as extern "C" fn(_, _) -> _,
            );
            builder.add_method(
                sel!(constrainFrameRect:toScreen:),
                unconstrained_frame as extern "C" fn(_, _, _, _) -> _,
            );
            builder.register()
        });
        objc2::ffi::object_setClass(native, *subclass);
        let _: () = msg_send![native, setIgnoresMouseEvents: Bool::YES];
        let _: () = msg_send![native, setHidesOnDeactivate: Bool::NO];
        let _: () = msg_send![native, setHasShadow: Bool::NO];
        Retained::retain(native).expect("retain owned panel")
    };
    // AppKit notifications may reenter GPUI; finish these platform changes
    // between app updates, with an owned retain across the queued operation.
    cx.foreground_executor()
        .spawn(async move {
            // SAFETY: this task runs on the AppKit main thread and owns the panel.
            unsafe {
                let frame: NSRect = msg_send![&*native, frame];
                let _: () = msg_send![&*native, resignKeyWindow];
                let _: () = msg_send![&*native, resignMainWindow];
                let _: () =
                    msg_send![&*native, setFrameOrigin: NSPoint::new(-999.0, frame.origin.y)];
                let application: *mut AnyObject =
                    msg_send![class!(NSApplication), sharedApplication];
                let _: () = msg_send![application, deactivate];
            }
        })
        .detach();
}

fn host_snapshot(window: &Window, nonactivating: bool) -> Value {
    #[cfg(target_os = "macos")]
    {
        use objc2::{msg_send, runtime::Bool};
        // SAFETY: these are read-only properties of this live owned window.
        let (key, ignores_mouse, can_key, hides): (Bool, Bool, Bool, Bool) = unsafe {
            let native = native_host_window(window);
            (
                msg_send![native, isKeyWindow],
                msg_send![native, ignoresMouseEvents],
                msg_send![native, canBecomeKeyWindow],
                msg_send![native, hidesOnDeactivate],
            )
        };
        json!({"nonactivating": nonactivating, "key_window": key.as_bool(),
               "ignores_mouse": ignores_mouse.as_bool(), "can_key": can_key.as_bool(),
               "hides_on_deactivate": hides.as_bool(), "active": window.is_window_active()})
    }
    #[cfg(not(target_os = "macos"))]
    json!({"nonactivating": nonactivating, "active": window.is_window_active()})
}

struct EditorAssets;
impl AssetSource for EditorAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        Ok(render_gpui::callouts::icon_asset(path).map(std::borrow::Cow::Borrowed))
    }
    fn list(&self, _path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

struct Request {
    command: Value,
    reply: mpsc::Sender<Value>,
}
struct Lab {
    editor: Entity<NativeMarkdownEditor>,
    blur: FocusHandle,
    dark: bool,
    code_mode: bool,
    nonactivating: bool,
    frame_samples: Vec<f64>,
    frame_remaining: usize,
    frame_started: Instant,
    frame_reply: Option<mpsc::Sender<Value>>,
}

impl Lab {
    fn dispatch_input(command: &Value, window: &mut Window, cx: &mut App) -> Value {
        let started = Instant::now();
        match command["op"].as_str().unwrap_or("") {
            "key" => {
                let os = cx.platform_info().os;
                let Ok(key) = Keystroke::parse_with_os(command["key"].as_str().unwrap_or(""), os)
                else {
                    return json!({"error":"invalid keystroke"});
                };
                window.dispatch_keystroke(key, cx);
            }
            "mouse" => {
                let position = point(
                    px(command["x"].as_f64().unwrap_or(0.) as f32),
                    px(command["y"].as_f64().unwrap_or(0.) as f32),
                );
                let button = if command["button"] == "right" {
                    MouseButton::Right
                } else {
                    MouseButton::Left
                };
                let event = match command["kind"].as_str().unwrap_or("move") {
                    "down" => PlatformInput::MouseDown(MouseDownEvent {
                        button,
                        position,
                        click_count: 1,
                        ..Default::default()
                    }),
                    "up" => PlatformInput::MouseUp(MouseUpEvent {
                        button,
                        position,
                        click_count: 1,
                        ..Default::default()
                    }),
                    _ => PlatformInput::MouseMove(MouseMoveEvent {
                        position,
                        pressed_button: command["drag"]
                            .as_bool()
                            .unwrap_or(false)
                            .then_some(button),
                        ..Default::default()
                    }),
                };
                window.dispatch_event(event, cx);
            }
            _ => return json!({"error":"unknown platform input"}),
        }
        json!({"ack_ms": started.elapsed().as_secs_f64()*1000.})
    }
    fn frame(root: WeakEntity<Self>, window: &mut Window) {
        window.on_next_frame(move |window, cx| {
            let _ = root.update(cx, |lab, cx| {
                lab.frame_samples.push(lab.frame_started.elapsed().as_secs_f64() * 1000.0);
                lab.editor.update(cx, |editor, cx| editor.scroll_by(12.0, cx));
                lab.frame_remaining = lab.frame_remaining.saturating_sub(1);
                if lab.frame_remaining > 0 {
                    Self::frame(cx.entity().downgrade(), window);
                } else if let Some(reply) = lab.frame_reply.take() {
                    let _ = reply.send(json!({"frame_ms": lab.frame_samples, "scroll": lab.editor.read(cx).scroll_offset()}));
                }
            });
        });
        window.request_animation_frame();
    }

    fn command(&mut self, command: Value, window: &mut Window, cx: &mut Context<Self>) -> Value {
        let started = Instant::now();
        match command["op"].as_str().unwrap_or("") {
            "language" => {
                self.code_mode = command["language"].is_string();
                self.editor.update(cx, |editor, cx| {
                    editor.set_code_language(command["language"].as_str().map(str::to_owned), cx)
                });
                cx.notify();
            }
            "change-base" => self.editor.update(cx, |editor, cx| {
                editor.set_change_base(command["text"].as_str(), cx)
            }),
            "find" => self.editor.update(cx, |editor, cx| {
                editor.find(command["query"].as_str().unwrap_or(""), None, false, cx)
            }),
            "fold" => self.editor.update(cx, |editor, cx| {
                editor.toggle_fold(command["line"].as_u64().unwrap_or(0) as usize, cx)
            }),
            "peek" => self.editor.update(cx, |editor, cx| {
                editor.toggle_change_peek(command["byte"].as_u64().unwrap_or(0) as usize, cx)
            }),
            "peek-focus" => {
                let close = self.editor.read(cx).change_peek_focus().close.clone();
                close.focus(window, cx);
            }
            "diagram-capacity" => self
                .editor
                .read(cx)
                .set_diagram_render_capacity(command["capacity"].as_u64().unwrap_or(4) as usize),
            "revert" => self.editor.update(cx, |editor, cx| {
                editor.revert_change(command["byte"].as_u64().unwrap_or(0) as usize, cx)
            }),
            "slash" => self
                .editor
                .update(cx, |editor, cx| editor.request_slash_menu(cx)),
            "undo" => self.editor.update(cx, |editor, cx| {
                editor.undo(command["redo"].as_bool().unwrap_or(false), cx)
            }),
            "table" => {
                use parser::table_ui::{CellAddress, TableAction};
                let start = command["start"].as_u64().unwrap_or(0) as usize;
                let Some(table) = self.editor.read(cx).table_view(start) else {
                    return json!({"error":"table not mounted"});
                };
                let at = CellAddress {
                    row: command["row"].as_u64().unwrap_or(1) as usize,
                    column: command["column"].as_u64().unwrap_or(0) as usize,
                };
                let action = command["action"].as_str().unwrap_or("activate");
                if action == "snapshot" {
                    let table = table.read(cx);
                    let cell = &table.editor.cell;
                    return json!({
                        "table_cell_text": cell.document_text(),
                        "table_cell_composing": cell.is_composing(),
                        "table_cell_marked_utf16": cell.marked_range_utf16(),
                        "table_cell_selection_utf16": cell.selection_utf16(),
                    });
                }
                if action == "bounds" {
                    return json!({"bounds":table.read(cx).cell_bounds(at).map(|b|[f32::from(b.left()),f32::from(b.top()),f32::from(b.size.width),f32::from(b.size.height)])});
                }
                table.update(cx, |table, cx| match action {
                    "compose" => table.replace_and_mark_text_in_range(
                        None,
                        command["text"].as_str().unwrap_or(""),
                        None,
                        window,
                        cx,
                    ),
                    "input" => table.replace_text_in_range(
                        None,
                        command["text"].as_str().unwrap_or(""),
                        window,
                        cx,
                    ),
                    "activate" => table.activate_cell(at, window, cx),
                    "commit" => table.commit(cx),
                    "menu" => table.open_menu(
                        at,
                        point(
                            px(command["x"].as_f64().unwrap_or(200.) as f32),
                            px(command["y"].as_f64().unwrap_or(100.) as f32),
                        ),
                        window,
                        cx,
                    ),
                    "append-column" => table.apply_action(at, TableAction::AppendColumn, cx),
                    "append-row" => table.apply_action(at, TableAction::AppendRow, cx),
                    _ => {}
                });
            }
            "diagram" => {
                use engine::diagram::DiagramAction;
                let start = command["start"].as_u64().unwrap_or(0) as usize;
                let Some(diagram) = self.editor.read(cx).diagram_view(start) else {
                    return json!({"error":"diagram not mounted"});
                };
                if command["action"] == "bounds" {
                    let view = diagram.read(cx);
                    let preview = match &view.preview {
                        render_gpui::diagram::DiagramPreview::Loading => "loading",
                        render_gpui::diagram::DiagramPreview::Ready(_) => "ready",
                        render_gpui::diagram::DiagramPreview::Failed(_) => "failed",
                    };
                    return json!({"bounds":view.bounds.map(|b|[f32::from(b.left()),f32::from(b.top()),f32::from(b.size.width),f32::from(b.size.height)]),"preview":preview,"transform":format!("{:?}",view.interaction)});
                }
                let action = match command["action"].as_str().unwrap_or("") {
                    "zoom-in" => DiagramAction::ZoomIn,
                    "zoom-out" => DiagramAction::ZoomOut,
                    "expand" => DiagramAction::Expand,
                    "close" => DiagramAction::Close,
                    "source" => DiagramAction::EditSource,
                    _ => DiagramAction::Reset,
                };
                diagram.update(cx, |diagram, cx| diagram.dispatch(action, window, cx));
            }
            "bubble-focus" => {
                if let Some(menu) = self.editor.read(cx).bubble_menu() {
                    let handle = menu
                        .read(cx)
                        .button_focus_handle(command["index"].as_u64().unwrap_or(0) as usize)
                        .cloned();
                    if let Some(handle) = handle {
                        handle.focus(window, cx);
                    }
                }
            }
            "bubble-bounds" => {
                if let Some(menu) = self.editor.read(cx).bubble_menu() {
                    let menu = menu.read(cx);
                    if let Some(rect) = menu.state().rect() {
                        let b = editor_native::bubble_menu::menu_bounds(
                            rect,
                            scene::bubble_menu::MENU_SIZE,
                            scene::Size::new(
                                window.viewport_size().width.into(),
                                window.viewport_size().height.into(),
                            ),
                            menu.placement,
                            menu.offset,
                        );
                        return json!({"bounds":[b.left(),b.top(),b.size.width,b.size.height]});
                    }
                }
                return json!({"error":"bubble has no painted selection rectangle"});
            }
            "slash-bounds" => {
                return json!({"bounds":self.editor.read(cx).slash_menu_bounds().map(|b|[b.left(),b.top(),b.size.width,b.size.height])});
            }
            "capture" => {
                // Renders the window into an image without reading the screen,
                // so a nonactivating (offscreen) host can be captured too.
                let path = command["path"].as_str().expect("capture path").to_string();
                return match window.render_to_image(cx) {
                    Ok(image) => match image.save(&path) {
                        Ok(()) => json!({"path": path, "size": [image.width(), image.height()]}),
                        Err(error) => json!({"error": error.to_string()}),
                    },
                    Err(error) => json!({"error": error.to_string()}),
                };
            }
            "gutter-bounds" => {
                return json!({"bounds":self.editor.read(cx).gutter_bounds().map(|b|[f32::from(b.left()),f32::from(b.top()),f32::from(b.size.width),f32::from(b.size.height)])});
            }
            "open" | "load" => {
                let text = if command["op"] == "load" {
                    command["text"].as_str().expect("document text").to_string()
                } else {
                    std::fs::read_to_string(command["path"].as_str().expect("fixture path"))
                        .expect("read fixture")
                };
                self.editor.update(cx, |editor, cx| {
                    editor.load_document(&text, cx);
                    if let Some(query) = command["find_query"].as_str() {
                        editor.find(query, None, false, cx);
                    }
                    if command["markers"].as_bool().unwrap_or(false) {
                        editor.set_change_base(Some(&text), cx);
                    }
                });
            }
            "insert" => self.editor.update(cx, |editor, cx| {
                editor.command(
                    engine::Command::InsertText(command["text"].as_str().unwrap_or("").into()),
                    cx,
                );
            }),
            "selection" => self.editor.update(cx, |editor, cx| {
                let start = command["anchor"].as_u64().unwrap_or(0) as usize;
                let end = command["head"].as_u64().unwrap_or(start as u64) as usize;
                editor.select_utf16(start, end, cx);
            }),
            "compose" => self.editor.update(cx, |editor, cx| {
                editor.input_marked(None, command["text"].as_str().unwrap_or(""), None, cx);
            }),
            "commit" => self.editor.update(cx, |editor, cx| {
                editor.input_text(None, command["text"].as_str().unwrap_or(""), cx);
            }),
            "focus" => self.editor.read(cx).focus_handle(cx).focus(window, cx),
            "activate" => {
                if !self.nonactivating {
                    window.activate_window();
                }
                window.refresh();
            }
            "blur" => self.blur.focus(window, cx),
            "theme" => {
                self.dark = command["dark"].as_bool().unwrap_or(false);
                self.editor.update(cx, |editor, cx| {
                    editor.set_presentation(self.dark, false, None, cx)
                });
                cx.notify();
            }
            "scroll" => self.editor.update(cx, |editor, cx| {
                editor.scroll_by(command["pixels"].as_f64().unwrap_or(12.0) as f32, cx)
            }),
            "locate" => {
                let editor = self.editor.read(cx);
                let text = editor.document.surface.document_text();
                let marker = command["text"].as_str().unwrap_or("");
                let Some(start) = text.find(marker) else {
                    return json!({"error": "marker not found"});
                };
                let Some(bounds) = editor.source_bounds(start..start + marker.len()) else {
                    return json!({"error": "marker not painted"});
                };
                return json!({"x": f32::from(bounds.left() + bounds.size.width / 2.0), "y": f32::from(bounds.top() + bounds.size.height / 2.0)});
            }
            "snapshot" => {
                let editor = self.editor.read(cx);
                let surface = &editor.document.surface;
                return json!({"host": host_snapshot(window, self.nonactivating), "text": surface.document_text(), "selection": surface.selection_utf16(),
                    "syntax_error":editor.syntax_error(),
                    "changes":surface.line_change_kinds().into_iter().map(|(line,kind)|json!({"line":line,"byte":surface.session.buffer.char_to_byte(surface.session.buffer.line_start(line)),"kind":format!("{kind:?}")})).collect::<Vec<_>>(),
                    "slash_open":surface.slash_menu.is_open(),"slash_selected":surface.slash_menu.selected(),
                    "bubble_visible":editor.bubble_menu().is_some_and(|menu|menu.read(cx).state().visible()),
                    "marked": surface.marked_range_utf16(), "focused": window.focused(cx).is_some() && !self.blur.is_focused(window), "root_focused":editor.focus_handle(cx).is_focused(window),
                    "scroll": editor.scroll_offset(), "viewport": [f32::from(window.viewport_size().width), f32::from(window.viewport_size().height)],
                    "scale": window.scale_factor(), "ack_ms": started.elapsed().as_secs_f64() * 1000.0});
            }
            "quit" => cx.quit(),
            _ => return json!({"error": "unknown command"}),
        }
        json!({"ack_ms": started.elapsed().as_secs_f64() * 1000.0})
    }
}

impl Render for Lab {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.blur)
            .size_full()
            .relative()
            .bg(if self.dark {
                rgb(0x1c1d21)
            } else {
                rgb(0xffffff)
            })
            .child(
                div()
                    .absolute()
                    .left(px(150.0))
                    .top(px(48.0))
                    .w(px(if self.code_mode { 700.0 } else { 692.0 }))
                    .h(px(720.0))
                    .child(self.editor.clone()),
            )
    }
}

#[cfg(unix)]
fn command_listener(data_dir: &std::path::Path) -> std::os::unix::net::UnixListener {
    std::os::unix::net::UnixListener::bind(data_dir.join("editor.sock"))
        .expect("bind new owned socket")
}

#[cfg(windows)]
fn command_listener(data_dir: &std::path::Path) -> std::net::TcpListener {
    let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .expect("bind owned loopback endpoint");
    // Publish a complete endpoint without replacing another running host's file.
    let temporary = data_dir.join(format!(".editor.tcp-{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .expect("create owned endpoint metadata");
    writeln!(file, "{}", listener.local_addr().expect("loopback address"))
        .expect("write endpoint metadata");
    file.sync_all().expect("sync endpoint metadata");
    drop(file);
    std::fs::hard_link(&temporary, data_dir.join("editor.tcp"))
        .expect("publish new owned endpoint");
    std::fs::remove_file(temporary).expect("remove owned temporary endpoint");
    listener
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let argument = |name: &str| {
        args.windows(2)
            .find(|pair| pair[0] == name)
            .map(|pair| pair[1].clone())
            .unwrap_or_else(|| panic!("{name} is required"))
    };
    let data_dir = PathBuf::from(argument("--data-dir"));
    std::fs::create_dir_all(&data_dir).expect("create isolated directory");
    let listener = command_listener(&data_dir);
    let (sender, receiver) = unbounded::<Request>();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut line = String::new();
            if BufReader::new(&stream).read_line(&mut line).is_err() {
                continue;
            }
            let Ok(command) = serde_json::from_str(&line) else {
                continue;
            };
            let (reply, result) = mpsc::channel();
            if sender.unbounded_send(Request { command, reply }).is_err() {
                break;
            }
            if let Ok(result) = result.recv() {
                let _ = writeln!(stream, "{result}");
            }
        }
    });
    let content = std::fs::read_to_string(argument("--fixture")).expect("read fixture");
    let dark = args.iter().any(|arg| arg == "--dark");
    let nonactivating = args.iter().any(|arg| arg == "--nonactivating");
    let read_only = args.iter().any(|arg| arg == "--read-only");
    gpui_platform::application().with_assets(EditorAssets).run(move |cx| {
        if nonactivating {
            #[cfg(target_os = "macos")]
            accessory_application();
            #[cfg(not(target_os = "macos"))]
            panic!("nonactivating capture host requires macOS");
        }
        cx.text_system()
            .add_fonts(editor_view::native::bundled_text_fonts())
            .expect("load production body fonts");
        let mut receiver: UnboundedReceiver<Request> = receiver;
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    // A one-pixel edge keeps the ordinary surface drawable.
                    point(px(if nonactivating { -999.0 } else { 80.0 }), px(80.0)),
                    size(px(1000.0), px(800.0)),
                ))),
                titlebar: None,
                focus: !nonactivating,
                kind: if nonactivating { WindowKind::PopUp } else { WindowKind::Normal },
                is_movable: !nonactivating,
                is_resizable: !nonactivating,
                is_minimizable: !nonactivating,
                ..Default::default()
            },
            move |window, cx| {
                if nonactivating {
                    #[cfg(target_os = "macos")]
                    isolate_platform_input(window, cx);
                }
                let editor = cx.new(|cx| NativeMarkdownEditor::new(&content, read_only, cx));
                editor.update(cx, |editor, cx| {
                    editor.set_presentation(dark, false, None, cx)
                });
                let window_handle = window.window_handle();
                let root = cx.new(|cx| Lab {
                    editor,
                    dark,
                    code_mode: false,
                    nonactivating,
                    blur: cx.focus_handle(),
                    frame_samples: Vec::new(),
                    frame_remaining: 0,
                    frame_started: Instant::now(),
                    frame_reply: None,
                });
                let task_root = root.downgrade();
                cx.spawn(async move |cx| {
                    while let Some(request) = receiver.next().await {
                        if matches!(request.command["op"].as_str(), Some("key"|"mouse")) {
                            let result=window_handle.update(cx,|_,window,cx|Lab::dispatch_input(&request.command,window,cx))
                                .unwrap_or_else(|error|json!({"error":error.to_string()}));
                            let _=request.reply.send(result);
                            continue;
                        }
                        if request.command["op"] == "paint" {
                            let _ = window_handle.update(cx, |_, window, _| {
                                window.on_next_frame(move |window, _| {
                                    let _ = request.reply.send(json!({
                                        "frame_callback": true,
                                        "viewport": [f32::from(window.viewport_size().width), f32::from(window.viewport_size().height)]
                                    }));
                                });
                                window.refresh();
                            });
                            continue;
                        }
                        if request.command["op"] == "frames" {
                            let _ = window_handle.update(cx, |_, window, cx| {
                                task_root.update(cx, |lab, cx| {
                                    lab.frame_samples.clear();
                                    lab.frame_started = Instant::now();
                                    lab.frame_remaining =
                                        request.command["count"].as_u64().unwrap_or(180) as usize;
                                    lab.frame_reply = Some(request.reply);
                                    Lab::frame(cx.entity().downgrade(), window);
                                })
                            });
                            continue;
                        }
                        let result = window_handle.update(cx, |_, window, cx| {
                            task_root.update(cx, |lab, cx| lab.command(request.command, window, cx))
                        });
                        let _ = request.reply.send(
                            result
                                .ok()
                                .and_then(Result::ok)
                                .unwrap_or_else(|| json!({"error":"window closed"})),
                        );
                    }
                })
                .detach();
                root
            },
        )
        .expect("open owned editor window");
        if !nonactivating {
            cx.activate(true);
        }
    });
}
