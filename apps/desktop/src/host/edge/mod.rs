//! The edge window on the desktop: opening and removing it, and the
//! window-system calls the shell's edge makes through [`EdgePlatform`]
//! (AppKit on macOS, X11 on Linux; other platforms offer no edge).

pub(crate) mod capture;
#[cfg(any(target_os = "macos", test))]
pub(crate) mod capture_life;
pub(crate) mod native;

use std::cell::RefCell;

use gpui::{
    App, WeakEntity, Window, WindowBackgroundAppearance, WindowHandle, WindowKind, WindowOptions,
};

use ::shell::edge::model::{Layer, Sample, Side, Target};
use ::shell::edge::option_tap::OptionGesture;
use ::shell::edge::WINDOW_ID;
use ::shell::shell::{ChroShell, EdgePlatform};

thread_local! {
    static WINDOW: RefCell<Option<WindowHandle<ChroShell>>> = const { RefCell::new(None) };
}

pub(crate) fn exists() -> bool {
    WINDOW.with(|window| window.borrow().is_some())
}

pub(crate) fn window_handle() -> Option<WindowHandle<ChroShell>> {
    WINDOW.with(|window| *window.borrow())
}

/// Asks the edge for a step: something it reflects changed outside it.
pub(crate) fn wake(cx: &mut App) {
    if let Some(handle) = window_handle() {
        let _ = handle.update(cx, |shell, _, _| shell.wake_edge());
    }
}

/// Shows or removes the edge window. The edge shell gets its own host view
/// over the process services, like every window.
pub(crate) fn sync(enabled: bool, cx: &mut App) {
    if !native::supported() {
        return;
    }
    if !enabled {
        let handle = WINDOW.with(|window| window.borrow_mut().take());
        if let Some(handle) = handle {
            let _ = handle.update(cx, |shell, window, cx| {
                shell.prepare_window_close(window, cx);
                window.remove_window();
            });
            crate::windowing::restore_from_edge(cx);
            cx.set_menus(crate::native_menu::menus());
        }
        return;
    }
    if exists() {
        return;
    }
    let opened = cx.open_window(
        WindowOptions {
            titlebar: None,
            kind: WindowKind::PopUp,
            window_background: WindowBackgroundAppearance::Transparent,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            show: false,
            focus: false,
            ..Default::default()
        },
        move |window, cx| {
            native::configure(window, false);
            native::dock(window, Side::default(), false, false);
            let (options, host) =
                crate::windowing::shell_options(WINDOW_ID, None, None, None, window, cx);
            let shell = ::shell::open(host.clone(), host.surface_mount(), options, window, cx);
            let closing = shell.downgrade();
            window.on_window_should_close(cx, move |_window, cx| {
                let _ = closing.update(cx, |shell, cx| shell.close_edge_panel(cx));
                false
            });
            shell
        },
    );
    match opened {
        Ok(handle) => {
            WINDOW.with(|window| *window.borrow_mut() = Some(handle));
            cx.set_menus(crate::native_menu::menus());
            let _ = handle.update(cx, |shell, window, cx| {
                shell.start_services(cx);
                shell.start_edge(window, cx);
            });
        }
        Err(error) => tracing::error!(%error, "failed to create edge window"),
    }
}

/// The desktop's edge platform, shared by every window.
pub(crate) struct DesktopEdgePlatform;

struct FocusBar(gpui::Entity<ChroShell>);

impl gpui::Render for FocusBar {
    fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        use gpui::{px, ParentElement as _, Styled as _};
        // The composer already supplies 24pt on each side and 32pt below.
        // Leave 40pt at each side and 48pt below for the offset shadow.
        gpui::div()
            .size_full()
            .px(px(16.))
            .pb(px(16.))
            .child(self.0.update(cx, |shell, cx| shell.render_focus_bar(cx)))
    }
}

fn focus_bar_bounds(screen: gpui::Bounds<gpui::Pixels>) -> gpui::Bounds<gpui::Pixels> {
    use gpui::{point, px, size, Bounds};
    let width = screen.size.width.min(px(940.));
    let height = screen.size.height.min(px(540.));
    Bounds::new(
        point(screen.center().x - width / 2., screen.bottom() - height),
        size(width, height),
    )
}

impl EdgePlatform for DesktopEdgePlatform {
    fn open_focus_bar(
        &self,
        shell: gpui::Entity<ChroShell>,
        main: &Window,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        use gpui::AppContext as _;
        let display = main
            .display(cx)
            .or_else(|| cx.primary_display())
            .ok_or_else(|| anyhow::anyhow!("No display"))?;
        // On macOS visible_bounds converts NSScreen.visibleFrame to GPUI coordinates.
        let bounds = focus_bar_bounds(display.visible_bounds());
        let handle = cx.open_window(
            WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                display_id: Some(display.id()),
                titlebar: None,
                kind: WindowKind::PopUp,
                window_background: WindowBackgroundAppearance::Transparent,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                ..Default::default()
            },
            move |window, cx| {
                #[cfg(target_os = "macos")]
                native::configure(window, true);
                shell.update(cx, |shell, cx| shell.mount_focus_bar(window, cx));
                let weak = shell.downgrade();
                window.on_window_should_close(cx, move |_, cx| {
                    let _ = weak.update(cx, |shell, cx| shell.close_focus_bar(false, cx));
                    false
                });
                cx.new(|cx: &mut gpui::Context<FocusBar>| {
                    cx.observe(&shell, |_, _, cx| cx.notify()).detach();
                    cx.spawn_in(window, async move |bar, cx| loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(16))
                            .await;
                        if bar
                            .update_in(cx, |bar, window, cx| {
                                if !capture::is_open() {
                                    if let Some(sample) = native::sample() {
                                        bar.0.update(cx, |shell, cx| {
                                            shell.sample_focus_escape(sample.escape, window, cx)
                                        });
                                    }
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    })
                    .detach();
                    FocusBar(shell)
                })
            },
        )?;
        native::hide_window(main);
        handle.update(cx, |_, window, cx| {
            ::shell::activation::app(cx);
            ::shell::activation::window(window);
        })?;
        Ok(())
    }
    fn restore_main(&self, window: &Window) {
        native::reveal_window(window);
        ::shell::activation::window(window);
    }
    fn capture_attachment(
        &self,
        shell: WeakEntity<ChroShell>,
        full: bool,
        help: &'static str,
        window: &Window,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        capture::open(
            shell,
            capture::Purpose::Attachment {
                full,
                bar: window.window_handle(),
            },
            help,
            window,
            cx,
        )?;
        native::hide_window(window);
        Ok(())
    }

    fn window(&self) -> Option<WindowHandle<ChroShell>> {
        window_handle()
    }

    fn show(&self, window: &Window, visible: bool) {
        native::show(window, visible);
    }

    fn dock(
        &self,
        window: &Window,
        side: Side,
        capture: bool,
        panel_open: bool,
    ) -> Option<(f32, f32)> {
        native::dock(window, side, capture, panel_open)
    }

    fn set_layer(&self, window: &Window, layer: Layer) {
        native::set_layer(window, layer);
    }

    fn take_pointer(&self, window: &Window, take: bool) {
        native::take_pointer(window, take);
    }

    fn text_entry(&self, window: &Window, typing: bool, open: bool) {
        native::text_entry(window, typing, open);
    }

    fn drop_side(&self, window: &Window) -> Side {
        native::drop_side(window)
    }

    fn local_cursor(&self, window: &Window, global: (f32, f32)) -> Option<(f32, f32)> {
        native::local_cursor(window, global)
    }

    fn input(&self) -> Option<futures::stream::BoxStream<'static, Sample>> {
        use futures::StreamExt as _;
        let (samples, input) = futures::channel::mpsc::unbounded();
        // Off the main thread: the poll wakes the app only for input the
        // edge reads.
        std::thread::Builder::new()
            .name("chro-edge-input".into())
            .spawn(move || native::sample_input(samples))
            .inspect_err(|error| tracing::error!(%error, "edge input sampling did not start"))
            .ok()?;
        Some(input.boxed())
    }

    fn play_sound(&self, name: &str) {
        native::play_sound(name);
    }

    fn main_in_front(&self) -> bool {
        crate::windowing::main_in_front()
    }

    fn open_capture(
        &self,
        shell: WeakEntity<ChroShell>,
        target: Target,
        help: &'static str,
        window: &Window,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        capture::open(shell, capture::Purpose::Edge(target), help, window, cx)
    }

    fn capture_listening(&self, cx: &App) -> bool {
        capture::listening(cx)
    }

    fn capture_gesture(&self, gesture: OptionGesture, cx: &mut App) {
        capture::gesture(gesture, cx);
    }

    #[cfg(feature = "edge-parity")]
    fn parity_config(&self) -> Option<::shell::edge::probe::Config> {
        let directory = settings::app_data_dir();
        // Measurements must never attach to the user's application profile.
        if !directory.starts_with("/tmp/edge-parity")
            && !directory.starts_with("/private/tmp/edge-parity")
        {
            return None;
        }
        serde_json::from_slice(&std::fs::read(directory.join("edge-parity.json")).ok()?).ok()
    }

    #[cfg(feature = "edge-parity")]
    fn write_parity_geometry(&self, report: &serde_json::Value) {
        use std::io::Write as _;
        let directory = settings::app_data_dir();
        let Ok(bytes) = serde_json::to_vec_pretty(report) else {
            return;
        };
        if let Ok(mut temporary) = tempfile::NamedTempFile::new_in(&directory) {
            if temporary.write_all(&bytes).is_ok() {
                let _ = temporary.persist(directory.join("edge-geometry.json"));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use gpui::{point, px, size, Bounds};

    #[test]
    fn focus_bar_is_centered_above_the_dock_with_room_for_shadows() {
        let work = Bounds::new(point(px(52.), px(39.)), size(px(1658.), px(1000.)));
        let bar = super::focus_bar_bounds(work);
        assert_eq!(bar.origin, point(px(411.), px(499.)));
        assert_eq!(bar.size, size(px(860. + 2. * 40.), px(540.)));
        assert_eq!(bar.bottom(), work.bottom());
    }

    #[test]
    fn focus_bar_fits_a_small_work_area() {
        let work = Bounds::new(point(px(20.), px(30.)), size(px(800.), px(480.)));
        assert_eq!(super::focus_bar_bounds(work), work);
    }
}
