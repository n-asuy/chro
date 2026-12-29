//! The remote browser: a desktop development server's page, drawn from the
//! desktop's JPEG frames. Taps, scrolls, keys and navigation go back to the
//! desktop's headless page.
//!
//! Frames are pulled one long poll at a time, and only while this screen is
//! on top, no sheet covers it and the app is in the foreground. Leaving the
//! screen keeps the desktop's page open; Close ends it.
use super::Panels;
use crate::services::localhost::{self, Action, Frame, FrameError, Key, PreviewSession, ViewMode};
use crate::services::Client;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::elevation::control_fill;
use crate::ui::segmented::{segmented, Segment};
use crate::ui::text_input::TextInput;
use crate::ui::{self, icon};
use gpui::{
    canvas, div, img, prelude::*, px, AnyElement, App, Bounds, ClickEvent, Context, Entity, Hsla,
    Image, ImageFormat, IntoElement, ObjectFit, PinchEvent, Pixels, Point, RenderImage,
    ScrollEvent, SharedString, Subscription, Task, Window,
};
use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

const TOP_BAR: f32 = 52.;
const TOOLBAR: f32 = 50.;
/// The local zoom steps the zoom control cycles through.
const ZOOM_STEPS: [f32; 3] = [1., 2., 3.];
const MAX_ZOOM: f32 = 4.;
/// Scrolls inside this window go to the desktop as one wheel action.
const WHEEL_BATCH: Duration = Duration::from_millis(50);
const LINE_HEIGHT: f32 = 40.;
/// How often the address bar and history buttons are refreshed while frames flow.
const STATE_REFRESH: Duration = Duration::from_millis(1500);
/// A desktop that answers "unchanged" faster than this is not holding the
/// request open, so the next one waits a little.
const FAST_ANSWER: Duration = Duration::from_millis(100);
const FAST_PAUSE: Duration = Duration::from_millis(150);

const UNSUPPORTED: &str = "Update Chro on your Mac to browse its development servers.";
const LOST: &str = "Preview unavailable. Check the connection to your Mac.";
const ENDED: &str = "This preview was closed on your Mac.";

/// The local zoom over the frame. At 1 the frame fits the stage; above it,
/// one-finger drags pan the zoomed frame instead of scrolling the page.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lens {
    zoom: f32,
    /// The zoomed frame's offset from centred, in points.
    pan: (f32, f32),
}

/// A rectangle in the stage's coordinates, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Placed {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

impl Lens {
    const FIT: Self = Self {
        zoom: 1.,
        pan: (0., 0.),
    };

    fn zoomed(self) -> bool {
        self.zoom > 1.
    }

    /// Where a `frame`-sized image sits in a `stage`: fitted, centred, then zoomed and panned.
    fn place(self, stage: (f32, f32), frame: (f32, f32)) -> Placed {
        let (frame_w, frame_h) = (frame.0.max(1.), frame.1.max(1.));
        let scale = (stage.0 / frame_w).min(stage.1 / frame_h) * self.zoom;
        let (width, height) = (frame_w * scale, frame_h * scale);
        Placed {
            x: (stage.0 - width) / 2. + self.pan.0,
            y: (stage.1 - height) / 2. + self.pan.1,
            width,
            height,
        }
    }

    /// `at` (stage coordinates) as a point of the frame, `0.0..=1.0` from its
    /// top left; `None` outside the frame.
    fn normalize(self, stage: (f32, f32), frame: (f32, f32), at: (f32, f32)) -> Option<(f64, f64)> {
        let placed = self.place(stage, frame);
        let nx = (at.0 - placed.x) / placed.width;
        let ny = (at.1 - placed.y) / placed.height;
        let unit = 0.0..=1.0;
        (unit.contains(&nx) && unit.contains(&ny)).then(|| (round(nx), round(ny)))
    }

    /// Keeps the zoomed frame over the stage: no gap opens at an edge.
    fn clamp(&mut self, stage: (f32, f32), frame: (f32, f32)) {
        let placed = Self {
            pan: (0., 0.),
            ..*self
        }
        .place(stage, frame);
        let max_x = ((placed.width - stage.0) / 2.).max(0.);
        let max_y = ((placed.height - stage.1) / 2.).max(0.);
        self.pan = (
            self.pan.0.clamp(-max_x, max_x),
            self.pan.1.clamp(-max_y, max_y),
        );
    }

    fn pan_by(&mut self, stage: (f32, f32), frame: (f32, f32), delta: (f32, f32)) {
        self.pan = (self.pan.0 + delta.0, self.pan.1 + delta.1);
        self.clamp(stage, frame);
    }

    /// Zooms to `zoom`, keeping the frame's point under `focus` where it is.
    fn zoom_to(&mut self, stage: (f32, f32), frame: (f32, f32), zoom: f32, focus: (f32, f32)) {
        let before = self.place(stage, frame);
        let anchor = (
            (focus.0 - before.x) / before.width,
            (focus.1 - before.y) / before.height,
        );
        self.zoom = zoom.clamp(1., MAX_ZOOM);
        let after = Self {
            pan: (0., 0.),
            ..*self
        }
        .place(stage, frame);
        self.pan = (
            focus.0 - anchor.0 * after.width - after.x,
            focus.1 - anchor.1 * after.height - after.y,
        );
        self.clamp(stage, frame);
    }

    /// The step after the current zoom; past the last one it fits again.
    fn next_step(self) -> f32 {
        ZOOM_STEPS
            .into_iter()
            .find(|step| *step > self.zoom + 0.01)
            .unwrap_or(1.)
    }
}

/// Four decimals: finer than any page's pixel, and short on the wire.
fn round(value: f32) -> f64 {
    (f64::from(value) * 10_000.).round() / 10_000.
}

/// Scroll deltas gathered between two wheel actions.
#[derive(Debug, Default, PartialEq)]
struct WheelBatch {
    at: (f64, f64),
    dx: f64,
    dy: f64,
}

impl WheelBatch {
    fn add(&mut self, at: (f64, f64), dx: f64, dy: f64) {
        self.at = at;
        self.dx += dx;
        self.dy += dy;
    }

    fn take(&mut self) -> Option<Action> {
        let batch = std::mem::take(self);
        (batch.dx != 0. || batch.dy != 0.).then_some(Action::Wheel {
            nx: batch.at.0,
            ny: batch.at.1,
            dx: batch.dx,
            dy: batch.dy,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    /// Sending `open`.
    Opening,
    /// Open, frames flowing.
    Live,
    /// Open, but this screen is covered or in the background: no frames.
    Paused,
    /// Waiting for the host to release the browser before listing ports again.
    Closing,
    /// Closed on the desktop.
    Ended,
    Failed(SharedString),
}

/// What one frame request brought.
enum Received {
    Image(Arc<RenderImage>),
    Unchanged,
    Ended,
    Failed(&'static str),
}

pub(crate) struct RemoteBrowser {
    panels: Rc<Panels>,
    port: u16,
    /// Where `open` starts: the route's path, then the last address shown.
    path: String,
    phase: Phase,
    session: Option<PreviewSession>,
    view_mode: ViewMode,
    frame: Option<Arc<RenderImage>>,
    lens: Lens,
    /// The stage's bounds in the window, as last painted.
    stage: Rc<Cell<Bounds<Pixels>>>,
    /// The stage's size before the input dock opens, for the page's viewport.
    area: (f32, f32),
    stream: Option<Task<()>>,
    /// Actions waiting to be sent, one at a time and in order.
    outbox: VecDeque<Action>,
    sending: bool,
    wheel: WheelBatch,
    wheel_waiting: bool,
    address: Entity<TextInput>,
    editing_address: bool,
    typing: Entity<TextInput>,
    keyboard: bool,
    active: bool,
    activation: Option<Subscription>,
}

impl RemoteBrowser {
    pub(super) fn new(panels: Rc<Panels>, port: u16, path: String, cx: &mut Context<Self>) -> Self {
        panels.observe_cover(cx, Self::sync_stream);
        cx.on_release(|this: &mut Self, cx| this.clear(cx)).detach();
        let view_mode = panels
            .defaults
            .string(ViewMode::STORAGE_KEY)
            .and_then(|key| ViewMode::from_key(&key))
            .unwrap_or(ViewMode::Mobile);
        let weak = cx.weak_entity();
        let address = TextInput::build(cx, "/path or URL");
        address.update(cx, |input, _| {
            input.set_bare(true);
            let weak = weak.clone();
            input.set_on_submit(move |text, window, cx| {
                window.blur(cx);
                weak.update(cx, |this, cx| this.navigate(text, cx)).ok();
            });
        });
        let typing = TextInput::build(cx, "Type into the focused field");
        typing.update(cx, |input, _| {
            input.set_bare(true);
            input.set_on_submit(move |text, _, cx| {
                weak.update(cx, |this, cx| this.send_text(text, true, cx))
                    .ok();
            });
        });
        Self {
            panels,
            port,
            path,
            phase: Phase::Opening,
            session: None,
            view_mode,
            frame: None,
            lens: Lens::FIT,
            stage: Rc::default(),
            area: (390., 720.),
            stream: None,
            outbox: VecDeque::new(),
            sending: false,
            wheel: WheelBatch::default(),
            wheel_waiting: false,
            address,
            editing_address: false,
            typing,
            keyboard: false,
            active: false,
            activation: None,
        }
    }

    fn client(&self) -> &Client {
        self.panels.calls.client()
    }

    fn clear(&mut self, cx: &mut App) {
        if let Some(old) = self.frame.take() {
            cx.drop_image(old, None);
        }
    }

    /// Starts or stops the frames as the screen is shown or covered.
    fn sync_stream(&mut self, cx: &mut Context<Self>) {
        let showing = self.active && self.panels.shows(cx.entity_id(), cx);
        match self.phase {
            Phase::Live if !showing => {
                self.stream = None;
                self.phase = Phase::Paused;
                cx.notify();
            }
            Phase::Paused if showing => {
                self.phase = Phase::Live;
                self.start_stream(cx);
                cx.notify();
            }
            _ => {}
        }
    }

    fn open(&mut self, cx: &mut Context<Self>) {
        self.phase = Phase::Opening;
        self.stream = None;
        let (viewport_width, viewport_height) = self.view_mode.viewport(self.area.0, self.area.1);
        let request = localhost::act(
            self.client(),
            &Action::Open {
                port: self.port,
                path: self.path.clone(),
                view_mode: self.view_mode,
                viewport_width,
                viewport_height,
            },
        );
        let port = self.port;
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(Some(session)) => {
                        this.session = None;
                        this.apply(session, cx);
                        this.phase = Phase::Paused;
                        this.sync_stream(cx);
                    }
                    Ok(None) => {
                        this.phase = Phase::Failed(
                            format!("Cannot open :{port}. Check that the server is running.")
                                .into(),
                        )
                    }
                    Err(error) => {
                        this.phase = Phase::Failed(
                            if error.code.as_str() == "forbidden"
                                || error.is(server_contract::operator::ErrorCode::NotFound)
                            {
                                UNSUPPORTED.into()
                            } else {
                                error.message.into()
                            },
                        )
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn start_stream(&mut self, cx: &mut Context<Self>) {
        let client = self.client().clone();
        let renderer = cx.svg_renderer();
        self.stream = Some(cx.spawn(async move |this, cx| {
            let mut force = true;
            let mut failures = 0u32;
            let mut refreshed = Instant::now();
            loop {
                let asked = Instant::now();
                let answer = localhost::frame(&client, force).await;
                force = false;
                let received = match answer {
                    Ok(Frame::Image(bytes)) => {
                        failures = 0;
                        let renderer = renderer.clone();
                        let image = cx
                            .background_spawn(async move {
                                Image::from_bytes(ImageFormat::Jpeg, bytes)
                                    .to_image_data(renderer)
                                    .ok()
                            })
                            .await;
                        image.map_or(Received::Unchanged, Received::Image)
                    }
                    Ok(Frame::Unchanged) => {
                        failures = 0;
                        if asked.elapsed() < FAST_ANSWER {
                            cx.background_executor().timer(FAST_PAUSE).await;
                        }
                        Received::Unchanged
                    }
                    Ok(Frame::Ended) => Received::Ended,
                    Err(FrameError::Unsupported) => Received::Failed(UNSUPPORTED),
                    Err(FrameError::Lost) if failures < 2 => {
                        failures += 1;
                        force = true;
                        cx.background_executor()
                            .timer(Duration::from_millis(400) * failures)
                            .await;
                        continue;
                    }
                    Err(FrameError::Lost) => Received::Failed(LOST),
                };
                let keep = this
                    .update(cx, |this, cx| this.receive(received, cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
                let loading = this
                    .read_with(cx, |this, _| {
                        this.session.as_ref().is_some_and(|s| s.loading)
                    })
                    .unwrap_or(false);
                if loading || refreshed.elapsed() >= STATE_REFRESH {
                    refreshed = Instant::now();
                    if let Ok(overview) = localhost::overview(&client).await {
                        this.update(cx, |this, cx| {
                            if let Some(session) = overview.session {
                                this.apply(session, cx);
                            }
                        })
                        .ok();
                    }
                }
            }
        }));
    }

    /// Takes one frame answer; false ends the stream.
    fn receive(&mut self, received: Received, cx: &mut Context<Self>) -> bool {
        if self.phase != Phase::Live {
            if let Received::Image(image) = received {
                cx.drop_image(image, None);
            }
            return false;
        }
        match received {
            Received::Image(image) => {
                let size = image.size(0);
                let fresh = self.frame.as_ref().is_none_or(|old| old.size(0) != size);
                self.clear(cx);
                self.frame = Some(image);
                if fresh {
                    self.lens = Lens::FIT;
                }
            }
            Received::Unchanged => return true,
            Received::Ended => {
                self.stream = None;
                self.phase = Phase::Ended;
            }
            Received::Failed(message) => {
                self.stream = None;
                self.phase = Phase::Failed(message.into());
            }
        }
        cx.notify();
        self.phase == Phase::Live
    }

    fn apply(&mut self, session: PreviewSession, cx: &mut Context<Self>) {
        if !session.supersedes(self.session.as_ref()) {
            return;
        }
        if let Some(mode) = session.view_mode {
            self.view_mode = mode;
        }
        self.path = session.address();
        self.session = Some(session);
        cx.notify();
    }

    fn is_open(&self) -> bool {
        matches!(self.phase, Phase::Live | Phase::Paused)
    }

    /// Queues `action` behind the ones not yet answered: typed text, keys
    /// and taps must reach the page in the order they were made.
    fn send(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.is_open() {
            self.outbox.push_back(action);
            self.drain(cx);
        }
    }

    /// Sends the queue one action at a time, then any gathered scroll.
    fn drain(&mut self, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        self.sending = true;
        cx.spawn(async move |this, cx| loop {
            let request = this
                .update(cx, |this, _| {
                    let next = this.outbox.pop_front().or_else(|| this.wheel.take());
                    match next {
                        Some(action) if this.is_open() => {
                            Some(localhost::act(this.client(), &action))
                        }
                        _ => {
                            this.outbox.clear();
                            this.sending = false;
                            None
                        }
                    }
                })
                .ok()
                .flatten();
            let Some(request) = request else {
                break;
            };
            let result = request.await;
            if this.update(cx, |this, cx| this.settle(result, cx)).is_err() {
                break;
            }
        })
        .detach();
    }

    fn settle(
        &mut self,
        result: Result<Option<PreviewSession>, crate::api::ApiError>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(Some(session)) => self.apply(session, cx),
            Ok(None) => {
                self.stream = None;
                self.phase = Phase::Ended;
                cx.notify();
            }
            Err(error) => self.panels.toast(error.message, cx),
        }
    }

    fn navigate(&mut self, input: &str, cx: &mut Context<Self>) {
        self.editing_address = false;
        let input = input.trim();
        if !input.is_empty() {
            self.send(
                Action::Navigate {
                    input: input.to_owned(),
                },
                cx,
            );
        }
        cx.notify();
    }

    fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if mode == self.view_mode {
            return;
        }
        self.view_mode = mode;
        self.lens = Lens::FIT;
        self.panels
            .defaults
            .set_string(ViewMode::STORAGE_KEY, Some(mode.key()));
        let (viewport_width, viewport_height) = mode.viewport(self.area.0, self.area.1);
        self.send(
            Action::SetViewMode {
                view_mode: mode,
                viewport_width,
                viewport_height,
            },
            cx,
        );
        cx.notify();
    }

    /// Types `text` into the page's focused field; an empty Return presses Enter.
    fn send_text(&mut self, text: &str, submit: bool, cx: &mut Context<Self>) {
        let action = if !text.is_empty() {
            Action::Type {
                text: text.to_owned(),
                submit,
            }
        } else if submit {
            Action::Key { key: Key::Enter }
        } else {
            return;
        };
        self.send(action, cx);
        self.typing
            .update(cx, |input, cx| input.set_content("", cx));
    }

    fn stage_size(&self) -> (f32, f32) {
        let size = self.stage.get().size;
        (f32::from(size.width), f32::from(size.height))
    }

    fn frame_size(&self) -> Option<(f32, f32)> {
        self.frame.as_ref().map(|frame| {
            let size = frame.size(0);
            (size.width.0 as f32, size.height.0 as f32)
        })
    }

    /// `at` (window coordinates) in the stage's coordinates.
    fn local(&self, at: Point<Pixels>) -> (f32, f32) {
        let origin = self.stage.get().origin;
        (f32::from(at.x - origin.x), f32::from(at.y - origin.y))
    }

    /// CSS pixels of the page per point of the drawn frame.
    fn css_per_point(&self) -> f32 {
        let (Some(frame), Some(session)) = (self.frame_size(), self.session.as_ref()) else {
            return 1.;
        };
        let placed = self.lens.place(self.stage_size(), frame);
        let css_width = match session.viewport_width {
            0 => frame.0,
            width => width as f32,
        };
        css_width / placed.width.max(1.)
    }

    /// The frame's size, once there is a frame and a painted stage to put it in.
    fn drawn_frame(&self) -> Option<(f32, f32)> {
        let (width, height) = self.stage_size();
        self.frame_size().filter(|_| width > 0. && height > 0.)
    }

    fn tap(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(frame) = self.drawn_frame() else {
            return;
        };
        if let Some((nx, ny)) = self
            .lens
            .normalize(self.stage_size(), frame, self.local(at))
        {
            self.send(Action::Tap { nx, ny }, cx);
        }
    }

    /// A drag: pans the zoomed frame, or scrolls the page in batches.
    fn scroll(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(frame) = self.drawn_frame() else {
            return;
        };
        let delta = event.delta.pixel_delta(px(LINE_HEIGHT));
        let delta = (f32::from(delta.x), f32::from(delta.y));
        let stage = self.stage_size();
        if self.lens.zoomed() {
            self.lens.pan_by(stage, frame, delta);
            cx.notify();
            return;
        }
        let at = self
            .lens
            .normalize(stage, frame, self.local(event.position))
            .unwrap_or((0.5, 0.5));
        // Content follows the finger: dragging up scrolls the page down.
        let scale = self.css_per_point();
        self.wheel.add(
            at,
            f64::from(-delta.0 * scale) + 0.,
            f64::from(-delta.1 * scale) + 0.,
        );
        // A scroll that starts while an action is out rides behind it;
        // otherwise it waits a moment to gather the rest of the drag.
        if !self.sending && !self.wheel_waiting {
            self.wheel_waiting = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(WHEEL_BATCH).await;
                this.update(cx, |this, cx| {
                    this.wheel_waiting = false;
                    this.drain(cx);
                })
                .ok();
            })
            .detach();
        }
    }

    fn pinch(&mut self, event: &PinchEvent, cx: &mut Context<Self>) {
        let Some(frame) = self.drawn_frame() else {
            return;
        };
        let zoom = self.lens.zoom * (1. + event.delta);
        let focus = self.local(event.position);
        self.lens.zoom_to(self.stage_size(), frame, zoom, focus);
        cx.notify();
    }

    fn zoom_step(&mut self, zoom: f32, cx: &mut Context<Self>) {
        let Some(frame) = self.drawn_frame() else {
            return;
        };
        let stage = self.stage_size();
        self.lens
            .zoom_to(stage, frame, zoom, (stage.0 / 2., stage.1 / 2.));
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        let request = localhost::act(self.client(), &Action::Close);
        self.stream = None;
        self.phase = Phase::Closing;
        self.clear(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.phase = Phase::Ended;
                cx.notify();
                // The user may have navigated away while the host was closing.
                if !this.panels.shows(cx.entity_id(), cx) {
                    return;
                }
                let panels = &this.panels;
                panels.back(cx);
                // Opening the browser dismissed the dock. Scan only after Close
                // so the list cannot offer to resume a session we just ended.
                let ports = cx.new(|cx| super::localhost::Servers::new(panels.clone(), cx));
                panels.present(ports.into(), true, cx);
                if let Err(error) = result {
                    panels.toast(error.message, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn edit_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_address = true;
        let address = self.path.clone();
        self.address
            .update(cx, |input, cx| input.set_content(address, cx));
        window.focus(&self.address.read(cx).focus_handle(), cx);
        window.request_virtual_keyboard();
        cx.notify();
    }

    fn toggle_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keyboard = !self.keyboard;
        if self.keyboard {
            window.focus(&self.typing.read(cx).focus_handle(), cx);
            window.request_virtual_keyboard();
        } else {
            window.blur(cx);
        }
        cx.notify();
    }
}

/// The stage's size before any input dock: the screen minus the bars.
fn stage_estimate(window: &Window) -> (f32, f32) {
    let insets = window.insets().effective();
    let viewport = window.viewport_size();
    let width = f32::from(viewport.width - insets.left - insets.right);
    let height = f32::from(viewport.height - insets.top - insets.bottom) - TOP_BAR - TOOLBAR;
    (width.max(1.), height.max(1.))
}

impl Render for RemoteBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.area = stage_estimate(window);
        if self.activation.is_none() {
            window.blur(cx);
            self.active = window.is_window_active();
            self.activation = Some(cx.observe_window_activation(window, |this, window, cx| {
                this.active = window.is_window_active();
                this.sync_stream(cx);
            }));
            self.open(cx);
        }
        let p = cx.palette().clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(self.top_bar(cx))
            .child(self.progress(cx))
            .child(self.stage_view(cx))
            .when(self.keyboard, |screen| {
                screen.child(self.input_dock(window, cx))
            })
            .child(self.toolbar(cx))
    }
}

impl RemoteBrowser {
    fn top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let address: AnyElement = if self.editing_address {
            div()
                .flex_1()
                .min_w_0()
                .text_style(TextStyle::new(14.))
                .child(self.address.clone())
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_style(TextStyle::new(14.))
                .text_color(p.fg)
                .child(self.path.clone())
                .into_any_element()
        };
        let pill = div()
            .id("browser-address")
            .debug_selector(|| "browser-address".into())
            .flex_1()
            .min_w_0()
            .h(px(36.))
            .px(px(10.))
            .gap(px(6.))
            .flex()
            .items_center()
            .rounded(px(18.))
            .bg(control_fill(cx))
            .child(
                div()
                    .flex_none()
                    .text_style(TextStyle::new(13.).mono().weight(600.))
                    .text_color(p.primary)
                    .child(format!(":{}", self.port)),
            )
            .child(address)
            .when(!self.editing_address, |pill| {
                pill.on_click(cx.listener(|this, _, window, cx| this.edit_address(window, cx)))
            });
        let trailing: AnyElement = if self.editing_address {
            div()
                .id("browser-address-cancel")
                .flex_none()
                .min_h(px(44.))
                .px(px(4.))
                .flex()
                .items_center()
                .text_style(ui::text::BODY)
                .text_color(p.primary)
                .child("Cancel")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.editing_address = false;
                    window.blur(cx);
                    cx.notify();
                }))
                .into_any_element()
        } else {
            let browser = cx.weak_entity();
            segmented(
                "browser-view-mode",
                self.view_mode,
                vec![
                    Segment::new(ViewMode::Mobile, "Mobile"),
                    Segment::new(ViewMode::Desktop, "Desktop"),
                ],
                move |mode, _, cx| {
                    browser
                        .update(cx, |this, cx| this.set_view_mode(mode, cx))
                        .ok();
                },
                cx,
            )
            .flex_none()
            .w(px(146.))
            .into_any_element()
        };
        div()
            .flex_none()
            .h(px(TOP_BAR))
            .flex()
            .items_center()
            .gap(px(6.))
            .pr(px(10.))
            .child(ui::back_button(
                cx,
                cx.listener(|this, _, _, cx| {
                    this.stream = None;
                    this.panels.back(cx);
                }),
            ))
            .child(pill)
            .child(trailing)
    }

    /// A hairline under the bar, in the accent colour while the page loads.
    fn progress(&self, cx: &App) -> impl IntoElement {
        let p = cx.palette();
        let loading = self.session.as_ref().is_some_and(|s| s.loading);
        div()
            .flex_none()
            .h(px(2.))
            .w_full()
            .bg(if loading { p.primary } else { p.border })
    }

    fn stage_view(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let stage = self.stage.clone();
        let mut view = div()
            .id("browser-stage")
            .debug_selector(|| "browser-stage".into())
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .bg(p.bg90)
            .child(
                canvas(move |bounds, _, _| stage.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            );
        if let (Some(image), Some(frame)) = (self.frame.clone(), self.frame_size()) {
            let placed = self.lens.place(self.stage_size(), frame);
            view = view
                .child(
                    img(image)
                        .absolute()
                        .left(px(placed.x))
                        .top(px(placed.y))
                        .w(px(placed.width))
                        .h(px(placed.height))
                        .object_fit(ObjectFit::Fill),
                )
                .on_click(
                    cx.listener(|this, event: &ClickEvent, _, cx| this.tap(event.position(), cx)),
                )
                .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| this.scroll(event, cx)))
                .on_pinch(cx.listener(|this, event: &PinchEvent, _, cx| this.pinch(event, cx)))
                .child(self.zoom_controls(cx));
        }
        if let Some(status) = self.status(cx) {
            view = view.child(status);
        }
        view
    }

    fn zoom_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let next = self.lens.next_step();
        let chip = |id: &'static str| {
            div()
                .id(id)
                .min_w(px(44.))
                .h(px(32.))
                .px(px(10.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .rounded(px(16.))
                .bg(p.toast)
                .text_style(TextStyle::new(13.).weight(600.))
                .text_color(gpui::white())
                .active(|s| s.opacity(0.7))
        };
        div()
            .absolute()
            .right(px(12.))
            .bottom(px(12.))
            .flex()
            .gap(px(8.))
            .occlude()
            .when(self.lens.zoomed(), |row| {
                row.child(
                    chip("browser-fit")
                        .child(icon("minimize-2", 14., gpui::white()))
                        .child("Fit")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.lens = Lens::FIT;
                            cx.notify();
                        })),
                )
            })
            .child(
                chip("browser-zoom")
                    .child(zoom_label(self.lens.zoom))
                    .on_click(cx.listener(move |this, _, _, cx| this.zoom_step(next, cx))),
            )
    }

    /// The line over the stage when there is no page to show, or the page failed.
    fn status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = cx.palette().clone();
        let page_error = self.session.as_ref().and_then(|s| s.error.clone());
        let (message, action): (SharedString, Option<(&'static str, Retry)>) = match &self.phase {
            Phase::Opening => (format!("Opening :{}…", self.port).into(), None),
            Phase::Live | Phase::Paused if page_error.is_some() => (
                page_error.unwrap_or_default().into(),
                Some(("Reload", Retry::Reload)),
            ),
            Phase::Live if self.frame.is_none() => ("Loading the page…".into(), None),
            Phase::Paused if self.frame.is_none() => ("Paused.".into(), None),
            Phase::Live | Phase::Paused => return None,
            Phase::Closing => ("Closing preview…".into(), None),
            Phase::Ended => (ENDED.into(), Some(("Open again", Retry::Open))),
            Phase::Failed(message) => (message.clone(), Some(("Retry", Retry::Open))),
        };
        let busy = action.is_none();
        let overlay = self.frame.is_some();
        Some(
            div()
                .absolute()
                .occlude()
                .left_0()
                .right_0()
                .when(overlay, |s| s.top_0())
                .when(!overlay, |s| s.top_0().bottom_0().justify_center())
                .flex()
                .flex_col()
                .items_center()
                .gap(px(10.))
                .px(px(24.))
                .py(px(14.))
                .when(overlay, |s| s.bg(p.bg))
                .when(busy, |s| s.child(ui::glyphs::working(20., p.t300)))
                .child(
                    div()
                        .text_center()
                        .whitespace_normal()
                        .text_style(ui::text::HINT)
                        .text_color(p.t300)
                        .child(message),
                )
                .when_some(action, |s, (label, retry)| {
                    s.child(
                        div()
                            .id("browser-retry")
                            .min_h(px(44.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .text_style(ui::text::DONE)
                            .text_color(p.primary)
                            .child(label)
                            .on_click(cx.listener(move |this, _, _, cx| match retry {
                                Retry::Reload => this.send(Action::Reload, cx),
                                Retry::Open => this.open(cx),
                            })),
                    )
                })
                .into_any_element(),
        )
    }

    /// Text and keys for the page's focused field.
    fn input_dock(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let focus = self.typing.read(cx).focus_handle();
        let focused = focus.is_focused(window);
        let key = |id: &'static str, label: &'static str, key: Key| {
            div()
                .id(id)
                .flex_1()
                .h(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(control_fill(cx))
                .text_style(TextStyle::new(14.).weight(500.))
                .text_color(p.fg)
                .active(|s| s.opacity(0.6))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.send(Action::Key { key }, cx)))
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(12.))
            .py(px(8.))
            .border_t_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(40.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(px(10.))
                            .border_1()
                            .border_color(if focused { p.primary } else { p.border })
                            .text_style(TextStyle::new(15.))
                            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                                window.focus(&focus, cx);
                                window.request_virtual_keyboard();
                            })
                            .child(self.typing.clone()),
                    )
                    .child(
                        div()
                            .id("browser-send")
                            .flex_none()
                            .h(px(40.))
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .rounded(px(10.))
                            .bg(p.primary)
                            .text_style(TextStyle::new(15.).weight(600.))
                            .text_color(p.primary_foreground)
                            .active(|s| s.opacity(0.85))
                            .child("Send")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let text = this.typing.read(cx).content().to_owned();
                                this.send_text(&text, false, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(key("browser-key-tab", "Tab", Key::Tab))
                    .child(key("browser-key-backspace", "⌫", Key::Backspace))
                    .child(key("browser-key-escape", "Esc", Key::Escape))
                    .child(key("browser-key-enter", "Return", Key::Enter)),
            )
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let open = self.is_open();
        let session = self.session.as_ref();
        let can_back = open && session.is_some_and(|s| s.can_go_back);
        let can_forward = open && session.is_some_and(|s| s.can_go_forward);
        let tool = |id: &'static str, glyph: &'static str, enabled: bool, color: Hsla| {
            div()
                .id(id)
                .flex_1()
                .h(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .when(enabled, |tool| tool.active(|s| s.opacity(0.5)))
                .child(icon(glyph, 21., if enabled { color } else { p.t400 }))
        };
        div()
            .flex_none()
            .h(px(TOOLBAR))
            .flex()
            .items_center()
            .px(px(8.))
            .border_t_1()
            .border_color(p.border)
            .child(
                tool("browser-back", "arrow-left", can_back, p.primary).when(can_back, |t| {
                    t.on_click(cx.listener(|this, _, _, cx| this.send(Action::Back, cx)))
                }),
            )
            .child(
                tool("browser-forward", "arrow-right", can_forward, p.primary)
                    .when(can_forward, |t| {
                        t.on_click(cx.listener(|this, _, _, cx| this.send(Action::Forward, cx)))
                    }),
            )
            .child(
                tool("browser-reload", "rotate-cw", open, p.primary).when(open, |t| {
                    t.on_click(cx.listener(|this, _, _, cx| this.send(Action::Reload, cx)))
                }),
            )
            .child(
                tool(
                    "browser-keyboard",
                    "type",
                    open,
                    if self.keyboard { p.fg } else { p.primary },
                )
                .when(open, |t| {
                    t.on_click(cx.listener(|this, _, window, cx| this.toggle_keyboard(window, cx)))
                }),
            )
            .child(tool("browser-close", "x", open, p.primary).when(open, |t| {
                t.on_click(cx.listener(|this, _, _, cx| this.close(cx)))
            }))
    }
}

#[derive(Clone, Copy)]
enum Retry {
    Reload,
    Open,
}

fn zoom_label(zoom: f32) -> String {
    if (zoom - zoom.round()).abs() < 0.05 {
        format!("{:.0}x", zoom.round())
    } else {
        format!("{zoom:.1}x")
    }
}

#[cfg(test)]
pub(super) mod harness {
    //! A desktop that answers the preview route, and a window with the dock's screens.
    use super::super::{screen, Panels};
    use crate::services::localhost::testing::JPEG;
    use crate::services::Client;
    use crate::shell::{Navigator, Route, ScreenFactory, Sheets, Shell, Toasts};
    use gpui::{AnyView, App, AppContext, Entity, TestAppContext, VisualTestContext};
    use mobile_link::client::testing::{binary_reply, default_answer, ok, FakeDesk, Received};
    use serde_json::{json, Value};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    pub struct Desk {
        desk: FakeDesk,
        pub client: Client,
        _runtime: tokio::runtime::Runtime,
    }

    impl Desk {
        /// Answers the overview with `overview`, a forced frame with a JPEG,
        /// any other frame with "unchanged", and an action with the page after it.
        pub fn new(overview: Value) -> Self {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap();
            let _entered = runtime.enter();
            let desk = FakeDesk::new();
            let seq = AtomicU64::new(0);
            let mode = Mutex::new(json!("mobile"));
            desk.answer(move |r: &Received| {
                if r.method != "request" {
                    return default_answer(r);
                }
                let params = &r.params;
                assert_eq!(params["path"], "/rpc/localhost-preview");
                let query = &params["query"];
                match params["method"].as_str() {
                    Some("GET") if query.get("frame").is_some() => {
                        if query.get("force").is_some() {
                            vec![binary_reply(&r.id, 200, "image/jpeg", JPEG)]
                        } else {
                            vec![ok(&r.id, json!({"status": 202, "body": null}))]
                        }
                    }
                    Some("GET") => vec![ok(&r.id, json!({"status": 200, "body": overview}))],
                    _ => {
                        let body = &params["body"];
                        if body["action"] == "close" {
                            let response = json!({"status": 200, "body": {"closed": true}});
                            return vec![ok(&r.id, response)];
                        }
                        let mut mode = mode.lock().unwrap();
                        if let Some(next) = body.get("view_mode") {
                            *mode = next.clone();
                        }
                        let state = json!({
                            "port": body["port"].as_u64().unwrap_or(5173),
                            "url": "http://localhost:5173/",
                            "view_mode": *mode,
                            "viewport_width": body["viewport_width"].as_u64().unwrap_or(390),
                            "viewport_height": body["viewport_height"].as_u64().unwrap_or(720),
                            "can_go_back": true,
                            "seq": seq.fetch_add(1, Ordering::SeqCst) + 1,
                        });
                        vec![ok(&r.id, json!({"status": 200, "body": state}))]
                    }
                }
            });
            let link = desk.link(&desk.offer().device_token);
            link.start();
            let client = Client::new(link, runtime.handle().clone());
            Self {
                desk,
                client,
                _runtime: runtime,
            }
        }

        /// The bodies of the actions sent, in order.
        pub fn posts(&self) -> Vec<Value> {
            self.desk
                .received("request")
                .into_iter()
                .filter(|r| r.params["method"] == "POST")
                .map(|r| r.params["body"].clone())
                .collect()
        }

        /// The frame requests sent, each with whether it was forced.
        pub fn frames(&self) -> Vec<bool> {
            self.desk
                .received("request")
                .into_iter()
                .filter(|r| r.params["query"].get("frame").is_some())
                .map(|r| r.params["query"].get("force").is_some())
                .collect()
        }
    }

    /// A window whose navigator builds the dock's screens over `root`.
    pub fn window<'a>(
        cx: &'a mut TestAppContext,
        desk: &Desk,
        root: impl FnOnce(Rc<Panels>, &mut App) -> AnyView + 'static,
    ) -> (Rc<Panels>, Entity<Navigator>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        let panels = cx.update(|cx| {
            crate::theme::Theme::install_for_tests(cx);
            fluid_ui::init(fluid_ui::Appearance::Light, true, cx);
            let shell = Shell {
                sheets: cx.new(|_| Sheets::default()),
                toasts: cx.new(|_| Toasts::default()),
            };
            Panels::new(
                desk.client.clone(),
                shell,
                Arc::new(crate::store::MemoryDefaults::default()),
                cx,
            )
        });
        let built = panels.clone();
        let (nav, cx) = cx.add_window_view(move |_, cx| {
            built.set_navigator(cx.weak_entity());
            let screens = built.clone();
            Navigator::new(
                root(built, cx),
                ScreenFactory {
                    has: Rc::new(|_, _| true),
                    build: Rc::new(move |route, _, cx| match route {
                        Route::Panel(route) => screen(route, &screens, cx),
                        _ => None,
                    }),
                },
            )
        });
        (panels, nav, cx)
    }

    /// Runs the app until `done` holds; the desk answers on its own threads.
    pub fn wait_for(
        cx: &mut VisualTestContext,
        what: &str,
        done: impl Fn(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {what}");
    }
}

#[cfg(test)]
mod tests {
    use super::harness::{wait_for, window, Desk};
    use super::*;
    use crate::shell::{Navigator, PanelRoute, Route, Toasts};
    use gpui::{point, ScrollDelta, TestAppContext, VisualTestContext};
    use serde_json::{json, Value};

    const STAGE: (f32, f32) = (400., 800.);

    #[test]
    fn the_frame_fits_the_stage_centred_and_taps_map_into_it() {
        let lens = Lens::FIT;
        // A 2:1 frame in a 400×800 stage: 400×200, centred vertically.
        let placed = lens.place(STAGE, (800., 400.));
        assert_eq!(
            placed,
            Placed {
                x: 0.,
                y: 300.,
                width: 400.,
                height: 200.
            }
        );
        assert_eq!(
            lens.normalize(STAGE, (800., 400.), (200., 400.)),
            Some((0.5, 0.5))
        );
        assert_eq!(
            lens.normalize(STAGE, (800., 400.), (100., 350.)),
            Some((0.25, 0.25))
        );
        assert_eq!(lens.normalize(STAGE, (800., 400.), (200., 299.)), None);
        assert_eq!(lens.normalize(STAGE, (800., 400.), (200., 501.)), None);
    }

    #[test]
    fn zooming_keeps_the_focus_still_and_taps_map_through_the_zoom() {
        let frame = (400., 800.);
        let mut lens = Lens::FIT;
        lens.zoom_to(STAGE, frame, 2., (100., 200.));
        assert_eq!(lens.zoom, 2.);
        // The point under the focus is still a quarter in on both axes.
        assert_eq!(
            lens.normalize(STAGE, frame, (100., 200.)),
            Some((0.25, 0.25))
        );
        // The stage centre now shows a point nearer the top left.
        let (nx, ny) = lens.normalize(STAGE, frame, (200., 400.)).unwrap();
        assert!((nx - 0.375).abs() < 1e-4 && (ny - 0.375).abs() < 1e-4);
        // Panning stops at the frame's edges.
        lens.pan_by(STAGE, frame, (10_000., 10_000.));
        assert_eq!(lens.pan, (200., 400.));
        assert_eq!(lens.normalize(STAGE, frame, (0., 0.)), Some((0., 0.)));
        lens.pan_by(STAGE, frame, (-10_000., -10_000.));
        assert_eq!(lens.normalize(STAGE, frame, (400., 800.)), Some((1., 1.)));
        lens.zoom_to(STAGE, frame, 9., (0., 0.));
        assert_eq!(lens.zoom, MAX_ZOOM);
        lens.zoom_to(STAGE, frame, 0.2, (0., 0.));
        assert_eq!(lens, Lens::FIT);
    }

    #[test]
    fn the_zoom_control_steps_through_and_back_to_fit() {
        let at = |zoom| {
            Lens {
                zoom,
                pan: (0., 0.),
            }
            .next_step()
        };
        assert_eq!(at(1.), 2.);
        assert_eq!(at(1.6), 2.);
        assert_eq!(at(2.), 3.);
        assert_eq!(at(3.), 1.);
        assert_eq!(at(3.5), 1.);
        assert_eq!(zoom_label(2.), "2x");
        assert_eq!(zoom_label(1.62), "1.6x");
    }

    #[test]
    fn scrolls_gather_into_one_wheel_action() {
        let mut batch = WheelBatch::default();
        assert_eq!(batch.take(), None);
        batch.add((0.2, 0.3), 0., 30.);
        batch.add((0.5, 0.5), 1., 45.);
        assert_eq!(
            batch.take(),
            Some(Action::Wheel {
                nx: 0.5,
                ny: 0.5,
                dx: 1.,
                dy: 75.
            })
        );
        assert_eq!(batch.take(), None);
    }

    fn browser_at(
        port: u16,
        nav: &Entity<Navigator>,
        cx: &mut VisualTestContext,
    ) -> Entity<RemoteBrowser> {
        nav.update_in(cx, |nav, window, cx| {
            nav.push(
                Route::Panel(PanelRoute::LocalhostBrowser {
                    port,
                    path: "/".into(),
                }),
                window,
                cx,
            );
            nav.top_view()
                .unwrap()
                .clone()
                .downcast::<RemoteBrowser>()
                .unwrap_or_else(|_| panic!("expected the remote browser"))
        })
    }

    /// A browser on `:5173` showing its first frame, as if in the foreground.
    fn live(
        cx: &mut TestAppContext,
    ) -> (
        Desk,
        Rc<Panels>,
        Entity<Navigator>,
        Entity<RemoteBrowser>,
        &mut VisualTestContext,
    ) {
        let desk = Desk::new(json!({"screencast": true}));
        let (panels, nav, cx) = window(cx, &desk, |_, cx| cx.new(|_| Toasts::default()).into());
        let browser = browser_at(5173, &nav, cx);
        wait_for(cx, "the open page", |cx| {
            browser.read_with(cx, |b, _| b.phase == Phase::Paused)
        });
        browser.update(cx, |browser, cx| {
            // Test windows are never active.
            browser.active = true;
            browser.sync_stream(cx);
        });
        wait_for(cx, "the first frame", |cx| {
            browser.read_with(cx, |b, _| {
                b.frame.is_some() && f32::from(b.stage.get().size.width) > 0.
            })
        });
        (desk, panels, nav, browser, cx)
    }

    fn actions(desk: &Desk, name: &str) -> Vec<Value> {
        desk.posts()
            .into_iter()
            .filter(|body| body["action"] == name)
            .collect()
    }

    #[gpui::test]
    fn opening_sends_the_phone_viewport_and_draws_a_forced_first_frame(cx: &mut TestAppContext) {
        let (desk, _, _, browser, cx) = live(cx);
        let open = &actions(&desk, "open")[0];
        let area = browser.read_with(cx, |b, _| b.area);
        let (width, height) = ViewMode::Mobile.viewport(area.0, area.1);
        assert_eq!(
            *open,
            json!({"action": "open", "port": 5173, "path": "/", "view_mode": "mobile",
                   "viewport_width": width, "viewport_height": height})
        );
        assert_eq!(desk.frames().first(), Some(&true));
        browser.read_with(cx, |b, _| {
            assert_eq!(b.phase, Phase::Live);
            assert!(b.session.as_ref().is_some_and(|s| s.can_go_back));
        });
    }

    #[gpui::test]
    fn taps_send_points_of_the_drawn_frame_even_when_zoomed(cx: &mut TestAppContext) {
        let (desk, _, _, browser, cx) = live(cx);
        // The window point at `(fx, fy)` of the drawn frame.
        let at = |b: &RemoteBrowser, fx: f32, fy: f32| {
            let placed = b.lens.place(b.stage_size(), b.frame_size().unwrap());
            let origin = b.stage.get().origin;
            point(
                origin.x + px(placed.x + placed.width * fx),
                origin.y + px(placed.y + placed.height * fy),
            )
        };
        browser.update(cx, |b, cx| {
            let center = at(b, 0.5, 0.5);
            b.tap(center, cx);
            b.zoom_step(2., cx);
            assert!(b.lens.zoomed());
            let quarter = at(b, 0.25, 0.75);
            b.tap(quarter, cx);
        });
        wait_for(cx, "two taps", |_| actions(&desk, "tap").len() == 2);
        let taps = actions(&desk, "tap");
        let point_of = |tap: &Value| (tap["nx"].as_f64().unwrap(), tap["ny"].as_f64().unwrap());
        let close = |(x, y): (f64, f64), (ex, ey): (f64, f64)| {
            (x - ex).abs() < 1e-3 && (y - ey).abs() < 1e-3
        };
        assert!(close(point_of(&taps[0]), (0.5, 0.5)), "{taps:?}");
        assert!(close(point_of(&taps[1]), (0.25, 0.75)), "{taps:?}");
    }

    #[gpui::test]
    fn drags_scroll_the_page_in_batches_and_pan_once_zoomed(cx: &mut TestAppContext) {
        let (desk, _, _, browser, cx) = live(cx);
        let (origin, scale) =
            browser.read_with(cx, |b, _| (b.stage.get().center(), b.css_per_point()));
        let drag = |dy: f32| ScrollEvent {
            position: origin,
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        };
        browser.update(cx, |b, cx| {
            for _ in 0..3 {
                b.scroll(&drag(-30.), cx);
            }
        });
        assert!(
            actions(&desk, "wheel").is_empty(),
            "scrolls wait for the batch"
        );
        cx.executor()
            .advance_clock(WHEEL_BATCH + Duration::from_millis(10));
        wait_for(cx, "the wheel action", |_| {
            !actions(&desk, "wheel").is_empty()
        });
        let wheels = actions(&desk, "wheel");
        assert_eq!(wheels.len(), 1, "{wheels:?}");
        assert_eq!(wheels[0]["dx"], 0.);
        let dy = wheels[0]["dy"].as_f64().unwrap();
        assert!((dy - f64::from(90. * scale)).abs() < 1e-3, "dy {dy}");
        assert!((wheels[0]["nx"].as_f64().unwrap() - 0.5).abs() < 1e-3);

        browser.update(cx, |b, cx| {
            b.zoom_step(2., cx);
            b.scroll(&drag(-30.), cx);
            assert_ne!(b.lens.pan, (0., 0.), "a zoomed drag pans the frame");
        });
        cx.executor().advance_clock(WHEEL_BATCH * 3);
        cx.run_until_parked();
        assert_eq!(actions(&desk, "wheel").len(), 1);
    }

    #[gpui::test]
    fn mobile_and_desktop_switch_the_page_width_and_are_remembered(cx: &mut TestAppContext) {
        let (desk, panels, _, browser, cx) = live(cx);
        let area = browser.read_with(cx, |b, _| b.area);
        browser.update(cx, |b, cx| b.set_view_mode(ViewMode::Desktop, cx));
        wait_for(cx, "the desktop width", |_| {
            !actions(&desk, "view_mode").is_empty()
        });
        let (_, height) = ViewMode::Desktop.viewport(area.0, area.1);
        assert_eq!(
            actions(&desk, "view_mode")[0],
            json!({"action": "view_mode", "view_mode": "desktop",
                   "viewport_width": 1280, "viewport_height": height})
        );
        assert_eq!(
            panels.defaults.string(ViewMode::STORAGE_KEY).as_deref(),
            Some("desktop")
        );
        browser.update(cx, |b, cx| b.set_view_mode(ViewMode::Mobile, cx));
        wait_for(cx, "the phone width", |_| {
            actions(&desk, "view_mode").len() == 2
        });
        let (width, height) = ViewMode::Mobile.viewport(area.0, area.1);
        assert_eq!(actions(&desk, "view_mode")[1]["viewport_width"], width);
        assert_eq!(actions(&desk, "view_mode")[1]["viewport_height"], height);
        browser.read_with(cx, |b, _| assert_eq!(b.view_mode, ViewMode::Mobile));
    }

    #[gpui::test]
    fn typed_text_and_keys_go_to_the_page(cx: &mut TestAppContext) {
        let (desk, _, _, browser, cx) = live(cx);
        browser.update(cx, |b, cx| {
            b.typing
                .update(cx, |input, cx| input.set_content("alice", cx));
            let text = b.typing.read(cx).content().to_owned();
            b.send_text(&text, false, cx);
            assert_eq!(
                b.typing.read(cx).content(),
                "",
                "sent text leaves the field"
            );
            b.send_text("hunter2", true, cx);
            b.send_text("", true, cx);
            b.send_text("", false, cx);
            b.send(Action::Key { key: Key::Tab }, cx);
            b.send(
                Action::Key {
                    key: Key::Backspace,
                },
                cx,
            );
        });
        wait_for(cx, "the input", |_| {
            actions(&desk, "type").len() == 2 && actions(&desk, "key").len() == 3
        });
        assert_eq!(
            actions(&desk, "type"),
            [
                json!({"action": "type", "text": "alice", "submit": false}),
                json!({"action": "type", "text": "hunter2", "submit": true}),
            ]
        );
        let keys: Vec<Value> = actions(&desk, "key")
            .into_iter()
            .map(|body| body["key"].clone())
            .collect();
        assert_eq!(keys, [json!("Enter"), json!("Tab"), json!("Backspace")]);
    }

    #[gpui::test]
    fn navigation_goes_to_the_desktop_and_close_ends_the_page(cx: &mut TestAppContext) {
        let (desk, panels, nav, browser, cx) = live(cx);
        browser.update(cx, |b, cx| {
            b.navigate("  /login ", cx);
            b.navigate("   ", cx);
            b.send(Action::Back, cx);
            b.send(Action::Forward, cx);
            b.send(Action::Reload, cx);
        });
        // The open and the four sent here: the blank address is not sent.
        wait_for(cx, "the navigation", |_| desk.posts().len() == 5);
        assert_eq!(
            actions(&desk, "navigate"),
            [json!({"action": "navigate", "input": "/login"})]
        );
        for name in ["back", "forward", "reload"] {
            assert_eq!(actions(&desk, name).len(), 1, "{name}");
        }
        browser.update(cx, |b, cx| b.close(cx));
        wait_for(cx, "the port list after close", |cx| {
            panels.shell.sheets.read_with(cx, |s, _| s.is_presented())
        });
        assert_eq!(actions(&desk, "close").len(), 1);
        nav.read_with(cx, |nav, _| assert_eq!(nav.top(), None));
        browser.read_with(cx, |b, _| {
            assert_eq!(b.phase, Phase::Ended);
            assert!(b.stream.is_none() && b.frame.is_none());
        });
    }

    #[gpui::test]
    fn frames_stop_the_moment_the_browser_is_covered_and_resume_when_shown(
        cx: &mut TestAppContext,
    ) {
        let (desk, panels, nav, browser, cx) = live(cx);
        let streaming = |browser: &Entity<RemoteBrowser>, cx: &mut VisualTestContext| {
            browser.read_with(cx, |b, _| (b.phase.clone(), b.stream.is_some()))
        };
        assert_eq!(streaming(&browser, cx), (Phase::Live, true));

        // The desk runs on another thread. Count the poll already sent
        // after the first image before checking for requests while covered.
        wait_for(cx, "the first unforced frame request", |_| {
            desk.frames().contains(&false)
        });

        // A sheet over it.
        panels.shell.sheets.update(cx, |sheets, cx| {
            sheets.present(cx.new(|_| Toasts::default()).into(), false, cx);
        });
        assert_eq!(streaming(&browser, cx), (Phase::Paused, false));
        let asked = desk.frames().len();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
        cx.run_until_parked();
        assert_eq!(desk.frames().len(), asked, "no frames while covered");

        // Shown again: a forced frame redraws it.
        panels
            .shell
            .sheets
            .update(cx, |sheets, cx| sheets.dismiss(cx));
        assert_eq!(streaming(&browser, cx), (Phase::Live, true));
        wait_for(cx, "the forced frame", |_| desk.frames().len() > asked);
        assert!(
            desk.frames()[asked],
            "the first frame after showing is forced"
        );

        // Another screen pushed over it.
        nav.update_in(cx, |nav, window, cx| {
            nav.push(Route::Panel(PanelRoute::MacScreen), window, cx);
        });
        assert_eq!(streaming(&browser, cx), (Phase::Paused, false));
        nav.update(cx, |nav, cx| nav.pop(cx));
        assert_eq!(streaming(&browser, cx), (Phase::Live, true));

        // The app going to the background.
        browser.update(cx, |b, cx| {
            b.active = false;
            b.sync_stream(cx);
        });
        assert_eq!(streaming(&browser, cx), (Phase::Paused, false));
    }
}
