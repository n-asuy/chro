//! A separately owned region picker. The frame is shown only after its
//! first painted layer, and Escape is watched independently of the input.

#[cfg(target_os = "macos")]
use super::capture_life::{LayerReport, Life, Step};
#[cfg(target_os = "macos")]
use ::shell::edge::model::Rect;
use ::shell::edge::model::Target;
#[cfg(target_os = "macos")]
use ::shell::prompt_input::PromptInput;
#[cfg(target_os = "macos")]
use futures::FutureExt as _;
#[cfg(target_os = "macos")]
use ui_core::host::{HostError, Media as _, VoiceCommand};

#[cfg(target_os = "macos")]
type Screenshot = futures::future::Shared<gpui::Task<Result<Vec<u8>, HostError>>>;

#[cfg(target_os = "macos")]
thread_local! {static CAPTURE:std::cell::Cell<Option<gpui::WindowHandle<Capture>>>=const {std::cell::Cell::new(None)};}

pub fn gesture(gesture: ::shell::edge::option_tap::OptionGesture, cx: &mut App) {
    #[cfg(target_os = "macos")]
    {
        let handle = CAPTURE.with(std::cell::Cell::get);
        if let Some(handle) = handle {
            let _ = handle.update(cx, |capture, _window, cx| capture.gesture(gesture, cx));
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (gesture, cx);
}

pub fn is_open() -> bool {
    #[cfg(target_os = "macos")]
    {
        CAPTURE.with(|slot| slot.get().is_some())
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

pub fn listening(cx: &App) -> bool {
    #[cfg(target_os = "macos")]
    {
        CAPTURE
            .with(std::cell::Cell::get)
            .is_some_and(|handle| handle.read(cx).is_ok_and(|capture| capture.dictating))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = cx;
        false
    }
}
#[cfg(any(target_os = "macos", feature = "edge-parity"))]
use gpui::prelude::*;
#[cfg(any(target_os = "macos", feature = "edge-parity"))]
use gpui::{div, px};
use gpui::{App, Window};
#[cfg(target_os = "macos")]
use gpui::{
    AppContext, Context, Entity, IntoElement, MouseButton, Render, WindowBackgroundAppearance,
    WindowKind, WindowOptions,
};
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use crate::host::{
    capture::{Content, ScreenCapture},
    privacy_guide::{self, PrivacyPane},
};

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Denial {
    OpenSettings,
    FollowPrompt,
}

#[cfg(target_os = "macos")]
fn denial(elapsed: Duration) -> Denial {
    // A cached rejection normally returns immediately. A slower reply may
    // reflect a choice in the system dialog, so leave opening Settings to it.
    if elapsed < Duration::from_millis(250) {
        Denial::OpenSettings
    } else {
        Denial::FollowPrompt
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn only_an_immediate_denial_opens_settings() {
    assert_eq!(denial(Duration::ZERO), Denial::OpenSettings);
    assert_eq!(denial(Duration::from_millis(249)), Denial::OpenSettings);
    assert_eq!(denial(Duration::from_millis(250)), Denial::FollowPrompt);
    assert_eq!(denial(Duration::from_millis(600)), Denial::FollowPrompt);
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug)]
struct ScreenInfo {
    screen: ui_core::host::Handle,
    /// The edge's and this overlay's window numbers, left out of captures
    /// while the overlay is open.
    excluded: [u32; 2],
}

#[cfg(target_os = "macos")]
pub struct Capture {
    shell: gpui::WeakEntity<::shell::shell::ChroShell>,
    purpose: Purpose,
    /// Resolved before the window opens: the first frame is drawn while the
    /// caller still holds the shell, so render must not read it.
    help: &'static str,
    start: Option<(f32, f32)>,
    rect: Option<Rect>,
    input: Entity<PromptInput>,
    screen: Option<ScreenInfo>,
    content: Option<Content>,
    life: Life,
    started: std::time::Instant,
    sending: bool,
    error: Option<String>,
    voice: ::shell::edge::voice::Session,
    media: std::rc::Rc<crate::host::media::DesktopMedia>,
    dictating: bool,
    voice_ready: bool,
    dictation_base: String,
    dictated: String,
    send_on_stop: bool,
    shot: Option<Screenshot>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone)]
pub enum Purpose {
    Edge(Target),
    Attachment {
        full: bool,
        bar: gpui::AnyWindowHandle,
    },
}

fn capture_text(en: &'static str, ja: &'static str) -> &'static str {
    match crate::native_menu::current_locale() {
        ui_core::i18n::Locale::Ja => ja,
        ui_core::i18n::Locale::En => en,
    }
}

pub fn open(
    shell: gpui::WeakEntity<::shell::shell::ChroShell>,
    purpose: Purpose,
    help: &'static str,
    edge_window: &Window,
    cx: &mut App,
) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    {
        privacy_guide::dismiss(cx);
        anyhow::ensure!(
            ScreenCapture::supported(),
            "{}",
            capture_text(
                "Region capture requires macOS 14 or later.",
                "範囲を指定して撮影するには macOS 14 以降が必要です。"
            )
        );
        let edge_number = super::native::ns_window(edge_window)
            .map(|ns| ns.windowNumber() as u32)
            .unwrap_or(0);
        let input = PromptInput::build(
            cx,
            capture_text("Ask about this region…", "選択した範囲について質問…"),
        );
        let media = crate::host::DesktopServices::global(cx).media.clone();
        let handle = cx.open_window(
            WindowOptions {
                titlebar: None,
                kind: WindowKind::PopUp,
                show: false,
                focus: false,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            move |window, cx| {
                super::native::configure(window, true);
                let screen = super::native::ns_window(window)
                    .and_then(|ns| {
                        ScreenCapture::cover_pointer_screen(
                            (ns as *const objc2_app_kit::NSWindow).cast_mut().cast(),
                        )
                        .ok()
                    })
                    .map(|(display_id, _scale, number)| {
                        for window in [edge_number, number] {
                            media.capture().exclude_window(window);
                        }
                        ScreenInfo {
                            screen: ui_core::host::Handle(u64::from(display_id)),
                            excluded: [edge_number, number],
                        }
                    });
                cx.new(|cx| {
                    // The send button follows whether anything is typed.
                    cx.observe(&input, |_, _, cx| cx.notify()).detach();
                    let weak: gpui::WeakEntity<Capture> = cx.weak_entity();
                    input.update(cx, |input, _cx| {
                        input.set_on_submit(move |_, window, cx| {
                            let weak = weak.clone();
                            let window = window.window_handle();
                            cx.defer(move |cx| {
                                let _ = window.update(cx, |_, window, cx| {
                                    let _ = weak.update(cx, |capture, cx| capture.send(window, cx));
                                });
                            });
                        });
                    });
                    Capture {
                        shell,
                        purpose,
                        help,
                        start: None,
                        rect: None,
                        input,
                        screen,
                        content: None,
                        life: Life::default(),
                        started: std::time::Instant::now(),
                        sending: false,
                        error: None,
                        voice: ::shell::edge::voice::Session::default(),
                        media: media.clone(),
                        dictating: false,
                        voice_ready: false,
                        dictation_base: String::new(),
                        dictated: String::new(),
                        send_on_stop: false,
                        shot: None,
                    }
                })
            },
        )?;
        CAPTURE.with(|slot| slot.set(Some(handle)));
        handle.update(cx, |capture, window, cx| {
            if matches!(capture.purpose, Purpose::Edge(_)) {
                capture.follow_voice(window, cx);
            }
            capture.life.page_load();
            let ready = cx.weak_entity();
            window.on_next_frame(move |window, cx| {
                let _ = ready.update(cx, |capture, cx| {
                    let step = capture.life.report(LayerReport::Ready);
                    if step == Step::Show {
                        capture.prepare(window, cx);
                    }
                    cx.notify();
                });
            });
            cx.spawn_in(window, async move |capture, cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                if capture
                    .update_in(cx, |capture, window, cx| {
                        let now = capture.started.elapsed().as_millis() as u64;
                        let escape = super::native::sample().is_some_and(|sample| sample.escape);
                        if capture.life.shown()
                            && (f32::from(window.viewport_size().width) <= 0.0
                                || f32::from(window.viewport_size().height) <= 0.0)
                        {
                            capture.fail(super::capture_life::Failure::Lost, window, cx);
                            return false;
                        }
                        if capture.dictating {
                            capture.life.report(LayerReport::EscHeld);
                            if escape {
                                let _ = capture.life.escape(true, now);
                                capture.cancel_voice(cx);
                                capture.dictating = false;
                                capture.send_on_stop = false;
                                capture.life.report(LayerReport::EscFree);
                                cx.notify();
                                return true;
                            }
                        }
                        if matches!(capture.life.escape(escape, now), Step::Close(_)) {
                            capture.close(window, cx);
                            return false;
                        }
                        if now > super::capture_life::READY_WITHIN_MS
                            && matches!(capture.life.deadline(), Step::Close(_))
                        {
                            capture.fail(super::capture_life::Failure::NotReady, window, cx);
                            return false;
                        }
                        true
                    })
                    .is_err_and(|_| true)
                {
                    break;
                }
            })
            .detach();
        })?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (shell, purpose, help, edge_window, cx);
        anyhow::bail!(
            "{}",
            capture_text(
                "Region capture is available on macOS only.",
                "範囲を指定した撮影は macOS でのみ利用できます。"
            )
        )
    }
}

#[cfg(target_os = "macos")]
impl Capture {
    /// Do not expose the picker until its single content query has resolved.
    /// This also prevents a fast drag from racing the permission prompt.
    fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |capture, cx| {
            let started = Instant::now();
            let result = ScreenCapture::probe().await;
            let elapsed = started.elapsed();
            let _ = capture.update_in(cx, |capture, window, cx| {
                match result {
                    Ok(content) => capture.content = Some(content),
                    Err(HostError::Denied) => return capture.denied(elapsed, window, cx),
                    Err(error) => {
                        tracing::warn!(%error, "capture preparation failed");
                        return capture.close(window, cx);
                    }
                }
                privacy_guide::dismiss(cx);
                if matches!(capture.purpose, Purpose::Attachment { full: true, .. }) {
                    let size = window.viewport_size();
                    capture.attach(
                        Rect {
                            x: 0.,
                            y: 0.,
                            width: size.width.into(),
                            height: size.height.into(),
                        },
                        window,
                        cx,
                    );
                } else {
                    ::shell::activation::app(cx);
                    super::native::show(window, true);
                    ::shell::activation::window(window);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn begin_screenshot(&mut self, rect: Rect, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(screen), Some(content)) = (self.screen, self.content.take()) else {
            return;
        };
        let region = ui_core::host::ScreenRegion {
            screen: screen.screen,
            rect: ui_core::host::Rect {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            },
        };
        let shot = self.media.capture().capture_region(content, region);
        self.shot = Some(
            cx.spawn_in(window, async move |capture, cx| {
                // Handle permission here, before the edge user types and sends.
                let started = Instant::now();
                let result = shot.await;
                let elapsed = started.elapsed();
                let _ = capture.update_in(cx, |capture, window, cx| match &result {
                    Ok(_) => privacy_guide::dismiss(cx),
                    Err(HostError::Denied) => capture.denied(elapsed, window, cx),
                    Err(_) => {}
                });
                result
            })
            .shared(),
        );
    }

    fn attach(&mut self, rect: Rect, window: &mut Window, cx: &mut Context<Self>) {
        self.sending = true;
        self.begin_screenshot(rect, window, cx);
        let shot = self.shot.take();
        cx.spawn_in(window, async move |capture, cx| {
            let result = match shot {
                Some(shot) => shot.await,
                None => Err(HostError::Disconnected),
            };
            let _ = capture.update_in(cx, |capture, window, cx| match result {
                Ok(bytes) => capture.dismiss(window, cx, Ok(Some(bytes))),
                Err(HostError::Denied) => {}
                Err(error) => {
                    tracing::warn!(%error, "capture attachment failed");
                    capture.close(window, cx);
                }
            });
        })
        .detach();
    }

    fn denied(&mut self, elapsed: Duration, window: &mut Window, cx: &mut Context<Self>) {
        let action = denial(elapsed);
        let edge = matches!(self.purpose, Purpose::Edge(_));
        let shell = self.shell.clone();
        self.dismiss(window, cx, Err(action));
        if action == Denial::FollowPrompt {
            privacy_guide::after_prompt(PrivacyPane::ScreenRecording, cx);
            return;
        }
        // Open Settings after the bar's deferred activation so the card
        // can follow the frontmost Settings window.
        cx.defer(move |cx| {
            let guided = privacy_guide::open(PrivacyPane::ScreenRecording, cx);
            if edge {
                let ja = matches!(
                    crate::native_menu::current_locale(),
                    ui_core::i18n::Locale::Ja
                );
                let message = match (guided, ja) {
                    (true, true) => "システム設定の「画面収録」に Chro をドラッグしてください。",
                    (true, false) => "Drag Chro into Screen Recording in System Settings.",
                    (false, true) => {
                        "システム設定で画面収録を許可してから、もう一度お試しください。"
                    }
                    (false, false) => "Allow Screen Recording in System Settings, then try again.",
                };
                let _ = shell.update(cx, |shell, cx| {
                    shell.edge_capture_failed(message.into(), cx)
                });
            }
        });
    }

    fn fail(
        &mut self,
        failure: super::capture_life::Failure,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(self.purpose, Purpose::Attachment { .. }) {
            tracing::warn!("{}", failure.reason());
            self.close(window, cx);
            return;
        }
        let _ = self.shell.update(cx, |shell, cx| {
            use super::capture_life::Failure;
            let message = match failure {
                Failure::NotReady => "撮影画面を開けませんでした。もう一度お試しください。",
                Failure::Lost => "撮影画面が閉じました。もう一度お試しください。",
                Failure::Reloaded => "撮影画面を再読み込みしました。もう一度お試しください。",
            };
            shell.edge_capture_failed(capture_text(failure.reason(), message).into(), cx);
        });
        self.close(window, cx);
    }
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx, Ok(None));
    }
    fn dismiss(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        result: Result<Option<Vec<u8>>, Denial>,
    ) {
        CAPTURE.with(|slot| slot.set(None));
        self.cancel_voice(cx);
        if let Some(screen) = self.screen.take() {
            for window in screen.excluded {
                self.media.capture().release_window(window);
            }
        }
        let _ = self.shell.update(cx, |shell, cx| match self.purpose {
            Purpose::Edge(_) => shell.edge_capture_closed(cx),
            Purpose::Attachment { bar, .. } => {
                // Restoring keyboard focus would steal it from Settings if
                // the user just chose to open it in the system dialog.
                if matches!(result, Err(Denial::FollowPrompt)) {
                    cx.defer(move |cx| {
                        let _ = bar.update(cx, |_, window, _| super::native::show(window, true));
                    });
                    return;
                }
                shell.focus_capture_result(result.map_err(|_| ()), cx);
                cx.defer(move |cx| {
                    let _ = bar.update(cx, |_, window, cx| {
                        ::shell::activation::app(cx);
                        super::native::show(window, true);
                        ::shell::activation::window(window);
                    });
                });
            }
        });
        window.remove_window();
    }

    fn gesture(
        &mut self,
        gesture: ::shell::edge::option_tap::OptionGesture,
        cx: &mut Context<Self>,
    ) {
        use ::shell::edge::option_tap::OptionGesture;
        if self.rect.is_none() || self.start.is_some() || self.sending {
            return;
        }
        match gesture {
            OptionGesture::HoldStart => {
                self.dictation_base = self.input.read(cx).content().to_owned();
                self.dictated.clear();
                let (owner, generation) = self.voice.begin("edge-capture");
                self.send_voice(
                    VoiceCommand::Start {
                        owner,
                        generation,
                        language: None,
                        live: true,
                    },
                    cx,
                );
                self.dictating = true;
                self.voice_ready = false;
                self.send_on_stop = false;
            }
            OptionGesture::HoldEnd | OptionGesture::Send => {
                if self.dictating {
                    if self.voice_ready {
                        self.send_on_stop = true;
                        if let Some(owner) = self.voice.stop() {
                            self.send_voice(VoiceCommand::Stop { owner }, cx);
                        }
                        super::native::play_sound("stop");
                    } else {
                        self.dictating = false;
                        self.cancel_voice(cx);
                        self.send_on_stop = false;
                    }
                }
            }
            OptionGesture::Summon => {}
        }
        cx.notify();
    }

    /// Feeds the host's voice events to this overlay's gesture; events of
    /// other owners are left alone.
    fn follow_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut events = self.media.voice_events();
        cx.spawn_in(window, async move |capture, cx| {
            use futures::StreamExt as _;
            while let Some(event) = events.next().await {
                let Ok(event) = event else {
                    continue;
                };
                let applied = capture.update_in(cx, |capture, window, cx| {
                    if capture.voice.receive(&event) {
                        capture.voice_events(window, cx);
                    }
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn send_voice(&self, command: VoiceCommand, cx: &mut Context<Self>) {
        let sent = self.media.voice(command);
        cx.foreground_executor()
            .spawn(async move {
                if let Err(error) = sent.await {
                    tracing::warn!(%error, "voice command failed");
                }
            })
            .detach();
    }

    fn cancel_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(owner) = self.voice.cancel() {
            self.send_voice(VoiceCommand::Cancel { owner }, cx);
        }
    }

    fn voice_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use ::shell::edge::voice::Event;
        for event in self.voice.drain() {
            match event {
                Event::Listening => {
                    self.voice_ready = true;
                    super::native::play_sound("start");
                }
                Event::Partial(text) => {
                    self.dictated = text;
                    self.update_dictated(cx);
                }
                Event::Stopped(text) => {
                    if !text.trim().is_empty() {
                        self.dictated = text;
                    }
                    self.update_dictated(cx);
                    self.dictating = false;
                    self.cancel_voice(cx);
                    self.life.report(LayerReport::EscFree);
                    if self.send_on_stop && !self.dictated.trim().is_empty() {
                        self.send_on_stop = false;
                        self.send(window, cx);
                    }
                }
                Event::Blocked => {
                    self.dictating = false;
                    self.error = Some(
                        capture_text(
                            "Allow microphone access in System Settings.",
                            "システム設定でマイクの使用を許可してください。",
                        )
                        .into(),
                    );
                }
                Event::ModelMissing => {
                    self.dictating = false;
                    self.error =
                        Some(capture_text("Download the voice model from the edge toolbar's Settings.","Edge のツールバーから「設定」を開き、音声モデルをダウンロードしてください。").into());
                }
                Event::Unavailable(error) | Event::Failed(error) => {
                    self.dictating = false;
                    self.error = Some(error);
                }
                Event::Levels(_) => {}
            }
            cx.notify();
        }
    }

    fn update_dictated(&self, cx: &mut Context<Self>) {
        let separator = if self.dictation_base.is_empty()
            || self.dictation_base.ends_with(char::is_whitespace)
        {
            ""
        } else {
            " "
        };
        let text = format!("{}{separator}{}", self.dictation_base, self.dictated);
        self.input
            .update(cx, |input, cx| input.set_content(text, cx));
    }
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).content().trim().to_owned();
        if self.sending || text.is_empty() || self.rect.is_none() {
            return;
        }
        #[cfg(target_os = "macos")]
        {
            if self.screen.is_none() {
                self.error = Some(
                    capture_text(
                        "The capture screen is no longer available.",
                        "撮影画面を利用できなくなりました。",
                    )
                    .into(),
                );
                cx.notify();
                return;
            }
            let rect = self.rect.unwrap();
            if self.shot.is_none() {
                self.begin_screenshot(rect, window, cx);
            }
            let shot = self.shot.clone();
            self.sending = true;
            self.error = None;
            cx.notify();
            cx.spawn_in(window, async move |capture, cx| {
                let image = match shot {
                    Some(shot) => shot.await,
                    None => Err(HostError::Disconnected),
                };
                let _ = capture.update_in(cx, |capture, window, cx| match image {
                    Ok(bytes) => {
                        let Purpose::Edge(target) = capture.purpose.clone() else {
                            return;
                        };
                        let handed = capture.shell.update(cx, |shell, cx| {
                            shell.edge_send(target, text, Some(bytes), cx)
                        });
                        if handed.is_ok() {
                            capture.finish(super::capture_life::End::Sent, window, cx);
                        } else {
                            capture.sending = false;
                            capture.error = Some(
                                capture_text(
                                    "The toolbar is no longer available.",
                                    "ツールバーを利用できなくなりました。",
                                )
                                .into(),
                            );
                            cx.notify();
                        }
                    }
                    Err(HostError::Denied) => {}
                    Err(error) => {
                        capture.sending = false;
                        capture.error = Some(error.to_string());
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn finish(
        &mut self,
        end: super::capture_life::End,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match end {
            super::capture_life::End::Failed(failure) => self.fail(failure, window, cx),
            _ => self.close(window, cx),
        }
    }
}

#[cfg(target_os = "macos")]
impl Render for Capture {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame = window.viewport_size();
        let mut root = div()
            .pixel_snap_border()
            .size_full()
            .relative()
            .font(::shell::palette::ui_font())
            .text_color(gpui::rgb(0xffffff))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|capture, event: &gpui::MouseDownEvent, _window, cx| {
                    if capture.rect.is_none() && !capture.sending {
                        capture.start = Some((event.position.x.into(), event.position.y.into()));
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(
                cx.listener(|capture, event: &gpui::MouseMoveEvent, _window, cx| {
                    cx.notify();
                    if let Some(start) = capture.start {
                        capture.rect = Some(Rect::between(
                            start,
                            (event.position.x.into(), event.position.y.into()),
                        ));
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|capture, event: &gpui::MouseUpEvent, window, cx| {
                    if let Some(start) = capture.start.take() {
                        let rect = Rect::between(
                            start,
                            (event.position.x.into(), event.position.y.into()),
                        );
                        if !rect.valid_pick() {
                            capture.close(window, cx);
                            return;
                        }
                        capture.rect = Some(rect);
                        if matches!(capture.purpose, Purpose::Attachment { .. }) {
                            capture.attach(rect, window, cx);
                            return;
                        }
                        capture.begin_screenshot(rect, window, cx);
                        let focus = capture.input.read(cx).focus_handle();
                        window.focus(&focus, cx);
                        cx.notify();
                    }
                }),
            );
        if self.rect.is_none() || self.start.is_some() {
            let chrome = ::shell::edge::chrome::picking_chrome(self.help, None);
            let dragging =
                self.start.is_some() && matches!(self.purpose, Purpose::Attachment { .. });
            root = root
                .cursor(gpui::CursorStyle::Crosshair)
                .child(chrome.when(dragging, |layer| layer.bg(gpui::transparent_black())));
        }
        if let Some(rect) = self.rect {
            root = root.child(
                div()
                    .pixel_snap_border()
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.width))
                    .h(px(rect.height))
                    .border(px(1.5))
                    .rounded(px(4.0))
                    .border_color(gpui::rgb(0xffffff))
                    .shadow(vec![
                        gpui::BoxShadow {
                            color: ::shell::edge::style::alpha(0, 0.32).into(),
                            offset: gpui::point(px(0.0), px(0.0)),
                            blur_radius: px(0.0),
                            spread_radius: px(9999.0),
                            inset: false,
                        },
                        gpui::BoxShadow {
                            color: ::shell::edge::style::alpha(0, 0.35).into(),
                            offset: gpui::point(px(0.0), px(0.0)),
                            blur_radius: px(0.0),
                            spread_radius: px(1.0),
                            inset: false,
                        },
                    ]),
            );
            if self.start.is_none() && matches!(self.purpose, Purpose::Edge(_)) {
                let left = (rect.x + rect.width / 2.0 - 165.0)
                    .max(12.0)
                    .min((f32::from(frame.width) - 342.0).max(12.0));
                let top = (rect.y + rect.height + 14.0)
                    .min(f32::from(frame.height) - 120.0)
                    .max(12.0);
                let input = self.input.read(cx);
                let send = if self.sending {
                    ::shell::edge::chrome::AskSend::Sending
                } else if input.content().trim().is_empty() {
                    ::shell::edge::chrome::AskSend::Empty
                } else {
                    ::shell::edge::chrome::AskSend::Ready
                };
                let focus = input.focus_handle();
                root = root.child(
                    div()
                        .pixel_snap_border()
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(330.0))
                        .child(::shell::edge::chrome::capture_ask(
                            self.input.clone(),
                            &focus,
                            self.error.clone().map(Into::into),
                            send,
                            cx.listener(|capture, _, window, cx| capture.send(window, cx)),
                        )),
                );
            }
        }
        if matches!(self.purpose, Purpose::Attachment { .. }) {
            let pos = window.mouse_position();
            root = root.child(guides(
                pos.x.into(),
                pos.y.into(),
                frame.width.into(),
                frame.height.into(),
                self.rect,
            ));
        }
        root
    }
}

#[cfg(target_os = "macos")]
fn guides(x: f32, y: f32, w: f32, h: f32, rect: Option<Rect>) -> gpui::Div {
    let line = |x, y, w, h, color| {
        div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .bg(gpui::rgba(color))
    };
    let mut layer = div().absolute().inset_0();
    for (offset, color) in [(1., 0x00000066), (0., 0xffffffaa)] {
        layer = layer.child(line(x + offset, 0., 1., h, color)).child(line(
            0.,
            y + offset,
            w,
            1.,
            color,
        ));
    }
    for (t, color) in [(3., 0x000000ee), (1., 0xffffffff)] {
        layer = layer
            .child(line(x - t / 2., y - 10., t, 20., color))
            .child(line(x - 10., y - t / 2., 20., t, color));
    }
    let label = if let Some(r) = rect {
        for left in [r.x, r.x + r.width] {
            for top in [r.y, r.y + r.height] {
                layer = layer.child(
                    line(left - 3., top - 3., 6., 6., 0xffffffff)
                        .rounded_full()
                        .border_1()
                        .border_color(gpui::rgba(0x000000aa)),
                );
            }
        }
        format!("{:.0} × {:.0}", r.width, r.height)
    } else {
        format!("x: {x:.0}, y: {y:.0}")
    };
    layer.child(
        div()
            .absolute()
            .left(px(if x + 144. > w { x - 136. } else { x + 14. }))
            .top(px(if y + 42. > h { y - 38. } else { y + 14. }))
            .bg(gpui::rgba(0x151519e6))
            .rounded(px(6.))
            .px(px(8.))
            .py(px(4.))
            .text_size(px(12.))
            .child(label),
    )
}
