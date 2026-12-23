//! Single-surface GPUI host. The Activity owns the main loop. Choreographer
//! pumps foreground tasks and GPUI frame requests on that same thread.
use anyhow::{anyhow, Result};
use futures::channel::oneshot;
use gpui::*;
use gpui_wgpu::{wgpu, CosmicTextSystem, WgpuContext, WgpuRenderer, WgpuSurfaceConfig};
use raw_window_handle::{
    AndroidDisplayHandle, AndroidNdkWindowHandle, DisplayHandle, HandleError, HasDisplayHandle,
    HasWindowHandle, RawDisplayHandle, RawWindowHandle, WindowHandle as NativeHandle,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    ffi::{c_void, OsString},
    path::{Path, PathBuf},
    ptr::NonNull,
    rc::Rc,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_release(window: *mut c_void);
}

/// Owns one reference from ANativeWindow_fromSurface. Wgpu may keep a
/// display handle for longer than the renderer that first supplied it.
#[derive(Debug)]
pub struct Surface(NonNull<c_void>);
// Android native windows are reference-counted and usable across threads.
// We never access the pointee directly. The renderer is kept on the UI thread.
unsafe impl Send for Surface {}
unsafe impl Sync for Surface {}
impl Drop for Surface {
    fn drop(&mut self) {
        unsafe { ANativeWindow_release(self.0.as_ptr()) }
    }
}
impl HasWindowHandle for Surface {
    fn window_handle(&self) -> Result<NativeHandle<'_>, HandleError> {
        let handle = AndroidNdkWindowHandle::new(self.0);
        Ok(unsafe { NativeHandle::borrow_raw(RawWindowHandle::AndroidNdk(handle)) })
    }
}
impl HasDisplayHandle for Surface {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        Ok(unsafe {
            DisplayHandle::borrow_raw(RawDisplayHandle::Android(AndroidDisplayHandle::new()))
        })
    }
}

struct Dispatcher {
    thread: thread::ThreadId,
    main: mpsc::Sender<RunnableVariant>,
    work: mpsc::Sender<RunnableVariant>,
    timers: mpsc::Sender<(Instant, RunnableVariant)>,
}

// Keep a single timer queue per host, even during a rapid sequence of gestures.
fn timer_queue(work: mpsc::Sender<RunnableVariant>) -> mpsc::Sender<(Instant, RunnableVariant)> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut queue = BTreeMap::<Instant, Vec<RunnableVariant>>::new();
        loop {
            let next = if let Some((&when, _)) = queue.first_key_value() {
                if when <= Instant::now() {
                    for task in queue.pop_first().unwrap().1 {
                        let _ = work.send(task);
                    }
                    continue;
                }
                match receive.recv_timeout(when.saturating_duration_since(Instant::now())) {
                    Ok(pair) => pair,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else if let Ok(pair) = receive.recv() {
                pair
            } else {
                break;
            };
            let (when, task) = next;
            queue.entry(when).or_default().push(task);
        }
    });
    send
}

impl PlatformDispatcher for Dispatcher {
    fn is_main_thread(&self) -> bool {
        thread::current().id() == self.thread
    }
    fn dispatch(&self, task: RunnableVariant, _: Priority) {
        let _ = self.work.send(task);
    }
    fn dispatch_on_main_thread(&self, task: RunnableVariant, _: Priority) {
        let _ = self.main.send(task);
    }
    fn dispatch_after(&self, duration: Duration, task: RunnableVariant) {
        if let Some(at) = Instant::now().checked_add(duration) {
            let _ = self.timers.send((at, task));
        }
    }
    fn spawn_realtime(&self, f: Box<dyn FnOnce() + Send>) {
        thread::spawn(f);
    }
}

#[derive(Debug)]
struct Screen(Cell<Bounds<Pixels>>);
impl PlatformDisplay for Screen {
    fn id(&self) -> DisplayId {
        DisplayId::new(1)
    }
    fn uuid(&self) -> Result<uuid::Uuid> {
        Ok(uuid::Uuid::nil())
    }
    fn bounds(&self) -> Bounds<Pixels> {
        self.0.get()
    }
    fn refresh_interval(&self) -> Option<Duration> {
        None
    }
}

type Callback<T, R = ()> = RefCell<Option<Box<dyn FnMut(T) -> R>>>;
type ResizeHandler = Box<dyn FnMut(Size<Pixels>, f32)>;
pub struct Host {
    renderer: RefCell<WgpuRenderer>,
    surface: Arc<Surface>,
    screen: Rc<Screen>,
    scale: f32,
    dispatcher: Arc<Dispatcher>,
    tasks: mpsc::Receiver<RunnableVariant>,
    fonts: Arc<CosmicTextSystem>,
    handle: Cell<Option<AnyWindowHandle>>,
    frame: Callback<RequestFrameOptions>,
    input: Callback<PlatformInput, DispatchEventResult>,
    active: Cell<bool>,
    activation: Callback<bool>,
    visibility: Callback<WindowVisibility>,
    resize: RefCell<Option<ResizeHandler>>,
    edit: RefCell<Option<PlatformInputHandler>>,
    dirty: Cell<bool>,
}

impl Host {
    /// Takes ownership of the reference returned by ANativeWindow_fromSurface.
    pub unsafe fn new(
        ptr: NonNull<c_void>,
        width: i32,
        height: i32,
        scale: f32,
    ) -> Result<Rc<Self>> {
        let surface = Arc::new(Surface(ptr));
        let config = WgpuSurfaceConfig {
            size: size(DevicePixels(width), DevicePixels(height)),
            transparent: false,
            preferred_present_mode: None,
        };
        // A Vulkan surface can keep ANativeWindow connected even if device
        // selection fails. Probe one backend at a time and release its surface
        // before creating the renderer's own surface with the chosen instance.
        let probe = |backends| -> Result<WgpuContext> {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends,
                display: Some(Box::new(surface.clone())),
                flags: Default::default(),
                backend_options: Default::default(),
                memory_budget_thresholds: Default::default(),
            });
            let target = instance.create_surface(surface.clone())?;
            WgpuContext::new(instance, &target, &config, None)
        };
        let context = probe(wgpu::Backends::VULKAN).or_else(|_| probe(wgpu::Backends::GL))?;
        // GPUI's sprite shaders use buffer bindings that are not multiples of
        // 16 bytes. Failing here lets the Activity explain an unsupported GPU.
        anyhow::ensure!(
            context
                .adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::BUFFER_BINDINGS_NOT_16_BYTE_ALIGNED),
            "GPU lacks support for the GPUI sprite buffer layout"
        );
        let renderer =
            WgpuRenderer::new(Rc::new(RefCell::new(Some(context))), &surface, config, None)?;
        let fonts = Arc::new(CosmicTextSystem::new_without_system_fonts("Roboto"));
        let files = [
            "Roboto-Regular.ttf",
            "Roboto-Medium.ttf",
            "Roboto-Bold.ttf",
            "NotoSansCJK-Regular.ttc",
            "NotoColorEmoji.ttf",
        ];
        fonts.add_fonts(
            files
                .iter()
                .filter_map(|name| {
                    std::fs::read(format!("/system/fonts/{name}"))
                        .ok()
                        .map(Into::into)
                })
                .collect(),
        )?;
        let (main, tasks) = mpsc::channel();
        let (work, queue) = mpsc::channel::<RunnableVariant>();
        let queue = Arc::new(Mutex::new(queue));
        for _ in 0..2 {
            let queue = queue.clone();
            thread::spawn(move || loop {
                let task = queue.lock().unwrap().recv();
                let Ok(task) = task else { break };
                task.run();
            });
        }
        let screen = Rc::new(Screen(Cell::new(layout(width, height, scale))));
        Ok(Rc::new(Self {
            surface,
            screen,
            scale,
            tasks,
            fonts,
            dispatcher: Arc::new(Dispatcher {
                thread: thread::current().id(),
                main,
                timers: timer_queue(work.clone()),
                work,
            }),
            renderer: RefCell::new(renderer),
            handle: Cell::new(None),
            active: Cell::new(true),
            dirty: Cell::new(true),
            frame: RefCell::default(),
            input: RefCell::default(),
            activation: RefCell::default(),
            visibility: RefCell::default(),
            resize: RefCell::default(),
            edit: RefCell::default(),
        }))
    }

    pub fn resize(&self, w: i32, h: i32) {
        let bounds = layout(w, h, self.scale);
        self.screen.0.set(bounds);
        self.renderer
            .borrow_mut()
            .update_drawable_size(size(DevicePixels(w), DevicePixels(h)));
        if let Some(callback) = self.resize.borrow_mut().as_mut() {
            callback(bounds.size, self.scale);
        }
        self.dirty.set(true);
    }

    pub fn set_active(&self, active: bool) {
        if self.active.replace(active) == active {
            return;
        }
        if let Some(callback) = self.activation.borrow_mut().as_mut() {
            callback(active);
        }
        if let Some(callback) = self.visibility.borrow_mut().as_mut() {
            callback(if active {
                WindowVisibility::Visible
            } else {
                WindowVisibility::Hidden
            });
        }
        self.dirty.set(true);
    }

    pub fn tick(&self) {
        if !self.active.get() {
            return;
        }
        for task in self.tasks.try_iter().take(64) {
            task.run();
        }
        if let Some(callback) = self.frame.borrow_mut().as_mut() {
            callback(RequestFrameOptions {
                force_render: self.dirty.replace(false),
                ..Default::default()
            });
        }
    }

    pub fn touch(&self, pointer: i32, phase: TouchPhase, x: f32, y: f32) {
        if let Some(input) = self.input.borrow_mut().as_mut() {
            input(PlatformInput::Touch(TouchEvent {
                id: TouchId(pointer as u64),
                phase,
                position: point(px(x / self.scale), px(y / self.scale)),
                ..Default::default()
            }));
        }
    }
}

fn layout(w: i32, h: i32, scale: f32) -> Bounds<Pixels> {
    Bounds::new(
        Point::default(),
        size(px(w as f32 / scale), px(h as f32 / scale)),
    )
}

pub struct Android(pub Rc<Host>);
struct Keyboard;
impl PlatformKeyboardLayout for Keyboard {
    fn id(&self) -> &str {
        "android"
    }
    fn name(&self) -> &str {
        "Android"
    }
}

fn unavailable<T>() -> Result<T> {
    Err(anyhow!("unavailable in the Android preview"))
}

impl Platform for Android {
    fn platform_info(&self) -> PlatformInfo {
        PlatformInfo {
            os: OperatingSystem::Android,
            target: PlatformTarget::Native,
        }
    }
    fn background_executor(&self) -> BackgroundExecutor {
        BackgroundExecutor::new(self.0.dispatcher.clone())
    }
    fn foreground_executor(&self) -> ForegroundExecutor {
        ForegroundExecutor::new(self.0.dispatcher.clone())
    }
    fn text_system(&self) -> Arc<dyn PlatformTextSystem> {
        self.0.fonts.clone()
    }
    fn run(&self, launch: Box<dyn FnOnce()>) {
        launch();
    }
    fn displays(&self) -> Vec<Rc<dyn PlatformDisplay>> {
        vec![self.0.screen.clone()]
    }
    fn primary_display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.0.screen.clone())
    }
    fn active_window(&self) -> Option<AnyWindowHandle> {
        self.0.handle.get()
    }
    fn open_window(
        &self,
        handle: AnyWindowHandle,
        _: WindowParams,
    ) -> Result<Box<dyn PlatformWindow>> {
        if self.0.handle.get().is_some() {
            return unavailable();
        }
        self.0.handle.set(Some(handle));
        Ok(Box::new(Android(self.0.clone())))
    }
    fn window_appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }
    fn keyboard_layout(&self) -> Box<dyn PlatformKeyboardLayout> {
        Box::new(Keyboard)
    }
    fn keyboard_mapper(&self) -> Rc<dyn PlatformKeyboardMapper> {
        Rc::new(DummyKeyboardMapper)
    }
    fn register_url_scheme(&self, _: &str) -> Task<Result<()>> {
        Task::ready(unavailable())
    }
    fn prompt_for_paths(
        &self,
        _: PathPromptOptions,
    ) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(unavailable());
        rx
    }
    fn prompt_for_new_path(
        &self,
        _: &Path,
        _: Option<&str>,
    ) -> oneshot::Receiver<Result<Option<PathBuf>>> {
        let (tx, rx) = oneshot::channel();
        let _ = tx.send(unavailable());
        rx
    }
    fn can_select_mixed_files_and_dirs(&self) -> bool {
        false
    }
    fn thermal_state(&self) -> ThermalState {
        ThermalState::Nominal
    }
    fn prevent_idle_sleep(&self, _: &str) -> Task<Result<ActivityGuard>> {
        Task::ready(unavailable())
    }
    fn app_path(&self) -> Result<PathBuf> {
        unavailable()
    }
    fn path_for_auxiliary_executable(&self, _: &str) -> Result<PathBuf> {
        unavailable()
    }
    fn is_cursor_visible(&self) -> bool {
        false
    }
    fn should_auto_hide_scrollbars(&self) -> bool {
        true
    }
    fn read_from_clipboard(&self) -> Option<ClipboardItem> {
        None
    }
    fn write_to_clipboard(&self, _: ClipboardItem) {}
    fn write_credentials(&self, _: &str, _: &str, _: &[u8]) -> Task<Result<()>> {
        Task::ready(unavailable())
    }
    fn read_credentials(&self, _: &str) -> Task<Result<Option<(String, Vec<u8>)>>> {
        Task::ready(unavailable())
    }
    fn delete_credentials(&self, _: &str) -> Task<Result<()>> {
        Task::ready(unavailable())
    }
    fn quit(&self) {}
    fn restart(&self, _: Option<PathBuf>, _: Vec<OsString>) {}
    fn activate(&self, _: bool) {}
    fn hide(&self) {}
    fn hide_other_apps(&self) {}
    fn unhide_other_apps(&self) {}
    fn on_displays_changed(&self, _: Box<dyn FnMut()>) {}
    fn open_url(&self, _: &str) {}
    fn on_open_urls(&self, _: Box<dyn FnMut(Vec<String>)>) {}
    fn reveal_path(&self, _: &Path) {}
    fn open_with_system(&self, _: &Path) {}
    fn on_quit(&self, _: Box<dyn FnMut() -> bool>) {}
    fn on_reopen(&self, _: Box<dyn FnMut()>) {}
    fn on_system_sleep(&self, _: Box<dyn FnMut()>) {}
    fn on_system_wake(&self, _: Box<dyn FnMut()>) {}
    fn set_menus(&self, _: Vec<Menu>, _: &Keymap) {}
    fn set_dock_menu(&self, _: Vec<MenuItem>, _: &Keymap) {}
    fn on_app_menu_action(&self, _: Box<dyn FnMut(&dyn Action)>) {}
    fn on_will_open_app_menu(&self, _: Box<dyn FnMut()>) {}
    fn on_validate_app_menu_command(&self, _: Box<dyn FnMut(&dyn Action) -> bool>) {}
    fn on_thermal_state_change(&self, _: Box<dyn FnMut()>) {}
    fn set_cursor_style(&self, _: CursorStyle) {}
    fn hide_cursor_until_mouse_moves(&self) {}
    fn on_keyboard_layout_change(&self, _: Box<dyn FnMut()>) {}
}

impl HasWindowHandle for Android {
    fn window_handle(&self) -> Result<NativeHandle<'_>, HandleError> {
        self.0.surface.window_handle()
    }
}
impl HasDisplayHandle for Android {
    fn display_handle(&self) -> Result<DisplayHandle<'_>, HandleError> {
        self.0.surface.display_handle()
    }
}

impl PlatformWindow for Android {
    fn bounds(&self) -> Bounds<Pixels> {
        self.0.screen.bounds()
    }
    fn window_bounds(&self) -> WindowBounds {
        WindowBounds::Fullscreen(self.bounds())
    }
    fn content_size(&self) -> Size<Pixels> {
        self.bounds().size
    }
    fn scale_factor(&self) -> f32 {
        self.0.scale
    }
    fn appearance(&self) -> WindowAppearance {
        WindowAppearance::Light
    }
    fn display(&self) -> Option<Rc<dyn PlatformDisplay>> {
        Some(self.0.screen.clone())
    }
    fn mouse_position(&self) -> Point<Pixels> {
        Point::default()
    }
    fn modifiers(&self) -> Modifiers {
        Modifiers::default()
    }
    fn capslock(&self) -> Capslock {
        Capslock::default()
    }
    fn set_input_handler(&mut self, handler: PlatformInputHandler) {
        *self.0.edit.borrow_mut() = Some(handler);
    }
    fn take_input_handler(&mut self) -> Option<PlatformInputHandler> {
        self.0.edit.take()
    }
    fn prompt(
        &self,
        _: PromptLevel,
        _: &str,
        _: Option<&str>,
        _: &[PromptButton],
    ) -> Option<oneshot::Receiver<usize>> {
        None
    }
    fn is_active(&self) -> bool {
        self.0.active.get()
    }
    fn visibility(&self) -> WindowVisibility {
        if self.is_active() {
            WindowVisibility::Visible
        } else {
            WindowVisibility::Hidden
        }
    }
    fn is_hovered(&self) -> bool {
        false
    }
    fn background_appearance(&self) -> WindowBackgroundAppearance {
        WindowBackgroundAppearance::Opaque
    }
    fn is_fullscreen(&self) -> bool {
        true
    }
    fn is_maximized(&self) -> bool {
        true
    }
    fn on_request_frame(&self, callback: Box<dyn FnMut(RequestFrameOptions)>) {
        self.0.frame.replace(Some(callback));
    }
    fn on_input(&self, callback: Box<dyn FnMut(PlatformInput) -> DispatchEventResult>) {
        self.0.input.replace(Some(callback));
    }
    fn on_active_status_change(&self, callback: Box<dyn FnMut(bool)>) {
        self.0.activation.replace(Some(callback));
    }
    fn on_visibility_change(&self, callback: Box<dyn FnMut(WindowVisibility)>) {
        self.0.visibility.replace(Some(callback));
    }
    fn on_resize(&self, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
        self.0.resize.replace(Some(callback));
    }
    fn draw(&self, scene: &Scene) {
        self.0.renderer.borrow_mut().draw(scene);
    }
    fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
        self.0.renderer.borrow().sprite_atlas().clone()
    }
    fn is_subpixel_rendering_supported(&self) -> bool {
        false
    }
    fn gpu_specs(&self) -> Option<GpuSpecs> {
        self.0.renderer.borrow().gpu_specs()
    }
    fn resize(&mut self, _: Size<Pixels>) {}
    fn activate(&self) {}
    fn set_title(&mut self, _: &str) {}
    fn set_background_appearance(&self, _: WindowBackgroundAppearance) {}
    fn minimize(&self) {}
    fn zoom(&self) {}
    fn toggle_fullscreen(&self) {}
    fn on_hover_status_change(&self, _: Box<dyn FnMut(bool)>) {}
    fn on_moved(&self, _: Box<dyn FnMut()>) {}
    fn on_display_changed(&self, _: Box<dyn FnMut()>) {}
    fn on_should_close(&self, _: Box<dyn FnMut() -> bool>) {}
    fn on_hit_test_window_control(&self, _: Box<dyn FnMut() -> Option<WindowControlArea>>) {}
    fn on_close(&self, _: Box<dyn FnOnce()>) {}
    fn on_appearance_changed(&self, _: Box<dyn FnMut()>) {}
    fn update_ime_position(&self, _: Bounds<Pixels>) {}
}
