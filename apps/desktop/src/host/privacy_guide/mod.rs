//! The privacy guide: when Chro opens a System Settings privacy list, a small
//! floating card docks under the System Settings window with the Chro icon and
//! drag-and-drop instructions. Dragging the chip hands the `.app` bundle to
//! the list the way Finder would, so the user never has to hunt for Chro with
//! the list's "+" button.
//!
//! The card shows only while System Settings is the frontmost app and follows
//! its main window; it closes when the permission is granted, the card is
//! closed, or System Settings quits. Only a `.app` bundle can be dropped, so a
//! bare development binary opens the pane without the guide.

mod model;

#[cfg(target_os = "macos")]
pub use model::PrivacyPane;

/// Opens the System Settings list for `pane` and starts the floating drag
/// guide when running from a macOS `.app` bundle. Returns `true` if the guide
/// was started.
#[cfg(target_os = "macos")]
pub fn open(pane: PrivacyPane, cx: &mut gpui::App) -> bool {
    cx.open_url(pane.url());
    mac::follow(pane, model::Watch::default(), cx)
}

/// Follow Settings only if the user opens it from the system prompt.
#[cfg(target_os = "macos")]
pub fn after_prompt(pane: PrivacyPane, cx: &mut gpui::App) {
    mac::follow(pane, model::Watch::after_prompt(), cx);
}

#[cfg(target_os = "macos")]
pub fn dismiss(cx: &mut gpui::App) {
    mac::dismiss(cx);
}

#[cfg(target_os = "macos")]
mod card;
#[cfg(target_os = "macos")]
mod native;

#[cfg(target_os = "macos")]
mod mac {
    use std::time::{Duration, Instant};

    use gpui::{
        point, px, size, App, AppContext, Bounds, Context, Entity, Global, Task,
        WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind, WindowOptions,
    };

    use objc2_app_kit::NSWorkspace;

    use super::card::GuideCard;
    use super::model::{guide_frame, PrivacyPane, Rect, Step, Watch};
    use super::native as guide_native;

    /// How often System Settings' window is polled (fast enough to track dragging).
    const POLL: Duration = Duration::from_millis(100);
    /// How often permission status is rechecked while the guide is open.
    const PERMISSION_POLL: Duration = Duration::from_secs(1);

    pub fn dismiss(cx: &mut App) {
        if let Some(global) = cx.try_global::<GlobalGuide>() {
            global.0.clone().update(cx, |guide, cx| guide.end(cx));
        }
    }

    pub fn follow(pane: PrivacyPane, watch: Watch, cx: &mut App) -> bool {
        if guide_native::app_bundle().is_none() {
            return false;
        }
        guide(cx).update(cx, |guide, cx| guide.start(pane, watch, cx));
        true
    }

    pub struct PrivacyGuide {
        pane: Option<PrivacyPane>,
        window: Option<WindowHandle<GuideCard>>,
        creating: bool,
        shown: Option<Rect>,
        poll: Option<Task<()>>,
        permission: Option<Task<()>>,
    }

    struct GlobalGuide(Entity<PrivacyGuide>);

    impl Global for GlobalGuide {}

    fn guide(cx: &mut App) -> Entity<PrivacyGuide> {
        if let Some(global) = cx.try_global::<GlobalGuide>() {
            return global.0.clone();
        }
        let guide = cx.new(|_| PrivacyGuide {
            pane: None,
            window: None,
            creating: false,
            shown: None,
            poll: None,
            permission: None,
        });
        cx.set_global(GlobalGuide(guide.clone()));
        guide
    }

    impl PrivacyGuide {
        pub fn pane(&self) -> Option<PrivacyPane> {
            self.pane
        }

        fn start(&mut self, pane: PrivacyPane, mut watch: Watch, cx: &mut Context<Self>) {
            self.pane = Some(pane);
            cx.notify();
            // Listing shareable content can itself open a TCC prompt. Only
            // the silent preflight is safe to repeat while following Settings.
            self.permission = Some(cx.spawn(async move |guide, cx| loop {
                cx.background_executor().timer(PERMISSION_POLL).await;
                if pane.granted(speech_to_text::privacy::access(pane.privacy())) {
                    let _ = guide.update(cx, |guide, cx| guide.end(cx));
                    break;
                }
            }));
            let mut last = Instant::now();
            self.poll = Some(cx.spawn(async move |guide, cx| loop {
                cx.background_executor().timer(POLL).await;
                let mut observation = cx.background_spawn(async { guide_native::observe() }).await;
                // With only a floating bar, Settings can own the first ordinary
                // window even while Chro (or another panel) is still active.
                if observation.settings_window.is_some()
                    && !NSWorkspace::sharedWorkspace()
                        .frontmostApplication()
                        .and_then(|app| app.bundleIdentifier())
                        .is_some_and(|id| id.to_string() == "com.apple.systempreferences")
                {
                    observation.settings_window = None;
                }
                let now = Instant::now();
                let step = watch.step(observation, (now - last).as_millis() as u64);
                last = now;
                if guide.update(cx, |guide, cx| guide.apply(step, cx)).is_err() || step == Step::End
                {
                    break;
                }
            }));
        }

        fn apply(&mut self, step: Step, cx: &mut Context<Self>) {
            match step {
                Step::Show(settings) => {
                    self.show(guide_frame(settings, &guide_native::displays()), cx);
                }
                Step::Hide => self.hide(cx),
                Step::End => self.end(cx),
            }
        }

        pub fn end(&mut self, cx: &mut Context<Self>) {
            if self.pane.take().is_none() {
                return;
            }
            self.poll = None;
            self.permission = None;
            self.hide(cx);
            cx.notify();
        }

        fn show(&mut self, frame: Rect, cx: &mut Context<Self>) {
            if self.shown == Some(frame) {
                return;
            }
            let Some(window) = self.window else {
                return self.create_window(frame, cx);
            };
            self.shown = Some(frame);
            let _ = window.update(cx, |_, window, cx| {
                guide_native::set_frame(window, frame, cx);
                guide_native::show_inactive(window, cx);
            });
        }

        fn hide(&mut self, cx: &mut Context<Self>) {
            if self.shown.take().is_none() {
                return;
            }
            if let Some(window) = self.window {
                let _ = window.update(cx, |_, window, cx| guide_native::hide(window, cx));
            }
        }

        /// Opens the window after this update because its view reads the guide.
        fn create_window(&mut self, frame: Rect, cx: &mut Context<Self>) {
            if self.creating {
                return;
            }
            self.creating = true;
            let this = cx.entity();
            cx.defer(move |cx| {
                let guide = this.clone();
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(frame.x as f32), px(frame.y as f32)),
                        size(px(frame.width as f32), px(frame.height as f32)),
                    ))),
                    titlebar: None,
                    focus: false,
                    show: false,
                    kind: WindowKind::PopUp,
                    is_movable: false,
                    is_resizable: false,
                    is_minimizable: false,
                    window_background: WindowBackgroundAppearance::Transparent,
                    ..Default::default()
                };
                let window = cx
                    .open_window(options, |window, cx| {
                        guide_native::configure_panel(window, cx);
                        // configure_panel queues the initial floating level. Follow
                        // it on the same executor, above the level-101 focus bar.
                        let handle = window.window_handle();
                        cx.spawn(async move |cx| {
                            let _ = handle.update(cx, |_, window, _| {
                                if let Some(ns) = crate::host::edge::native::ns_window(window) {
                                    ns.setLevel(crate::host::edge::native::CAPTURE_LEVEL + 1);
                                }
                            });
                        })
                        .detach();
                        cx.new(|cx| GuideCard::new(guide, cx))
                    })
                    .map_err(|error| tracing::warn!("privacy guide window: {error:#}"))
                    .ok();
                this.update(cx, |guide, cx| {
                    guide.creating = false;
                    guide.window = window;
                    if guide.pane.is_some() {
                        guide.show(frame, cx);
                    }
                });
            });
        }
    }
}
