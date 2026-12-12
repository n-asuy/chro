//! The parity probe (plan W5, E5): one portable snapshot of a window for the
//! parity suite. It names the window's regions and child surfaces with their
//! laid-out bounds, says whether the window has settled, and carries the
//! run's fixture, build, platform, theme, locale, viewport and clock tick.
//! Hosts write it where their suite reads it (a file on the desktop, a page
//! function on the web). Compiled only with the `parity-probe` feature.
//!
//! A sample marks every region dirty, so the next frame lays all of them
//! out again and records what it paints; regions and surfaces the frame
//! does not paint are absent. A window has settled when its last three
//! samples were each quiet (no frame and no feed since the sample before,
//! hydration complete) and reported the same layout, focus, prompt text and
//! accessibility tree as the sample before. Every snapshot carries a
//! [`SettleReport`]: the streak so far and what broke the agreement of that
//! sample with the one before.

use std::cell::RefCell;

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
    Pixels, Window, WindowId,
};
use serde::Serialize;
use std::rc::Rc;

use browser_view::SurfaceMount;
use ui_core::host::{Clock, Environment, Handle, HostFuture, Platform, SurfaceKind, Tick};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ParitySnapshot {
    /// The fixture spec hash the host read from the profile.
    pub fixture_revision: String,
    /// The build the host reports.
    pub binary: String,
    /// `mac`, `windows`, `linux` or `web`.
    pub platform: String,
    /// `light` or `dark`.
    pub theme: String,
    /// `en` or `ja`.
    pub locale: String,
    /// Logical px.
    pub viewport: (f32, f32),
    pub scale: f32,
    /// The host clock's tick, in microseconds.
    pub tick_us: u64,
    /// The last three samples were quiet and reported the same layout,
    /// focus, prompt text and accessibility tree.
    pub settled: bool,
    /// Why the window has or has not settled at this sample.
    pub settle: SettleReport,
    /// The sample's number in its window, from 1, given when the sample
    /// starts. A host samples one at a time, so the first sample that
    /// started after an action is numbered at least two above the last
    /// snapshot written before it; with samples taken on request (the web)
    /// any sample requested after the action is.
    pub sample: u64,
    /// The element or surface id that holds keyboard focus: `composer` or
    /// `file-editor` while one of their text inputs is focused. `None` when
    /// focus is elsewhere, including inside a native surface, whose focus
    /// the shell cannot observe.
    pub focused: Option<String>,
    /// The prompt text of the composer of the active pane, `None` when the
    /// pane has no composer.
    pub text: Option<String>,
    pub elements: Vec<ProbeElement>,
    pub surfaces: Vec<ProbeSurface>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ProbeElement {
    /// The region's name: the window regions `top-bar`, `sidebar`,
    /// `right-dock`, `session-header`, `conversation`, `composer`, `tooltip`
    /// and `edge`, and the named elements `approval-card`, `file-editor`,
    /// `settings-modal` and `onboarding-dialog` (the
    /// dialog panels, without their backdrops) and `session-menu` (the
    /// session menu, without its submenu). A second painted element of a
    /// name is `name#2`, in reading order.
    pub id: String,
    /// `[x, y, width, height]`, logical px, window-relative.
    pub bounds: [f32; 4],
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ProbeSurface {
    /// The surface's role, `file-surface` for any surface of a file view,
    /// else its kind (`browser`, `html`, `pdf`, `video`, `audio`, `editor`,
    /// `excalidraw`); a second painted surface of a name is `name#2`, in
    /// paint order.
    pub id: String,
    /// `[x, y, width, height]`, logical px, window-relative: the bounds the
    /// view lays the surface out at, on every platform.
    pub bounds: [f32; 4],
    /// The disjoint visible parts of the surface, logical px,
    /// window-relative, in reading order: what the sampled frame left of
    /// it once everything painted over it is taken out. Reported where the
    /// platform composites the surface as a native view (macOS, the
    /// browser); `None` where no such report exists.
    pub visible: Option<Vec<[f32; 4]>>,
}

/// What only the host knows about the run.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeIdentity {
    pub fixture_revision: String,
    pub binary: String,
}

/// What a frame laid out, by name, in paint order.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Collected {
    /// Elements named with [`crate::shell::probe_region`].
    pub(crate) elements: Vec<(String, Bounds<Pixels>)>,
    /// Child surfaces, named by their owner's role or else by their kind.
    pub(crate) surfaces: Vec<CollectedSurface>,
}

/// A child surface a frame laid out, and the mount that shows it, which
/// reports what of it stays visible once the frame is drawn.
pub(crate) struct CollectedSurface {
    pub(crate) name: String,
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) shown: Option<(Rc<dyn SurfaceMount>, Handle)>,
}

impl CollectedSurface {
    /// What the last frame drawn in `window` left visible of the surface,
    /// where its mount reports that.
    pub(crate) fn visible_region(&self, window: &Window) -> Option<Vec<[f32; 4]>> {
        let (mount, handle) = self.shown.as_ref()?;
        let region = mount.visible_region(*handle, window)?;
        Some(region.into_iter().map(bounds_array).collect())
    }
}

impl std::fmt::Debug for CollectedSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CollectedSurface")
            .field("name", &self.name)
            .field("bounds", &self.bounds)
            .field("handle", &self.shown.as_ref().map(|(_, handle)| *handle))
            .finish()
    }
}

/// Surfaces are the same when laid out under the same name at the same
/// bounds, as a frame that lays one out twice does.
impl PartialEq for CollectedSurface {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.bounds == other.bounds
    }
}

thread_local! {
    /// The window whose frame is being collected and what its frame laid
    /// out so far.
    static COLLECTING: RefCell<Option<(WindowId, Collected)>> = const { RefCell::new(None) };
}

/// Starts recording what `window` lays out.
pub(crate) fn begin_collecting(window: WindowId) {
    COLLECTING.with(|collecting| *collecting.borrow_mut() = Some((window, Collected::default())));
}

fn record(window: WindowId, record: impl FnOnce(&mut Collected)) {
    COLLECTING.with(|collecting| {
        if let Some((collected_window, collected)) = collecting.borrow_mut().as_mut() {
            if *collected_window == window {
                record(collected);
            }
        }
    });
}

/// Adds `item` once: a frame can lay the same element out twice (a
/// measuring pass, then the real one).
fn push_once<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// Records a named element laid out in `window`, when its frame is being
/// collected.
pub(crate) fn record_element(window: WindowId, id: &str, bounds: Bounds<Pixels>) {
    record(window, |collected| {
        push_once(&mut collected.elements, (id.to_owned(), bounds))
    });
}

/// Records a surface laid out in `window` and the mount showing it, when
/// its frame is being collected.
pub(crate) fn record_surface(
    window: WindowId,
    name: &str,
    bounds: Bounds<Pixels>,
    shown: Option<(Rc<dyn SurfaceMount>, Handle)>,
) {
    record(window, |collected| {
        push_once(
            &mut collected.surfaces,
            CollectedSurface {
                name: name.to_owned(),
                bounds,
                shown,
            },
        )
    });
}

/// What `window` laid out since [`begin_collecting`]; collection ends.
pub(crate) fn take_collected(window: WindowId) -> Collected {
    COLLECTING.with(|collecting| {
        let mut collecting = collecting.borrow_mut();
        match collecting.take() {
            Some((collected_window, collected)) if collected_window == window => collected,
            other => {
                *collecting = other;
                Collected::default()
            }
        }
    })
}

/// An element named for the probe: it lays out and paints as its child and
/// records its bounds while a sample collects the window's frame.
pub(crate) struct Measured {
    id: &'static str,
    child: AnyElement,
}

impl Measured {
    pub(crate) fn new(id: &'static str, child: AnyElement) -> Self {
        Self { id, child }
    }
}

impl Element for Measured {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        record_element(window.window_handle().window_id(), self.id, bounds);
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _state: &mut (),
        _prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

/// The host clock of a parity capture: the monotonic tick stays at 0, and
/// the wall time, time zone and locale are the capture's. Sleeps still take
/// real time on the clock beneath, as long as they ask from the frozen
/// tick: a deadline counts from 0.
///
/// Install it together with [`crate::motion::land_at_once`]: on a tick that
/// never moves no animation finishes, so motion has to land at once.
pub struct FrozenClock {
    inner: Rc<dyn Clock>,
    unix_millis: i64,
    timezone: String,
    locale: String,
}

impl FrozenClock {
    pub fn new(inner: Rc<dyn Clock>, unix_millis: i64, timezone: String, locale: String) -> Self {
        Self {
            inner,
            unix_millis,
            timezone,
            locale,
        }
    }
}

impl Clock for FrozenClock {
    fn monotonic(&self) -> Tick {
        Tick(0)
    }

    fn unix_millis(&self) -> i64 {
        self.unix_millis
    }

    fn sleep_until(&self, deadline: Tick) -> HostFuture<()> {
        let wait = deadline.saturating_duration_since(Tick(0));
        self.inner
            .sleep_until(self.inner.monotonic().saturating_add(wait))
    }

    fn environment(&self) -> Environment {
        Environment {
            timezone: self.timezone.clone(),
            locale: self.locale.clone(),
            ..self.inner.environment()
        }
    }

    fn timezone_name(&self, iana: String, locale: String) -> HostFuture<Option<String>> {
        self.inner.timezone_name(iana, locale)
    }
}

pub(crate) fn bounds_array(bounds: Bounds<Pixels>) -> [f32; 4] {
    [
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    ]
}

pub(crate) fn platform_name(platform: Platform) -> &'static str {
    match platform {
        Platform::Mac => "mac",
        Platform::Windows => "windows",
        Platform::Linux => "linux",
        Platform::Web => "web",
    }
}

pub(crate) fn surface_kind_name(kind: SurfaceKind) -> &'static str {
    match kind {
        SurfaceKind::Browser => "browser",
        SurfaceKind::Html => "html",
        SurfaceKind::Pdf => "pdf",
        SurfaceKind::Video => "video",
        SurfaceKind::Audio => "audio",
        SurfaceKind::Editor => "editor",
        SurfaceKind::Excalidraw => "excalidraw",
    }
}

/// Gives repeated names `name#2`, `name#3`, ... in the order given.
pub(crate) fn number_repeats(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = std::collections::HashMap::<String, usize>::new();
    names
        .into_iter()
        .map(|name| {
            let count = seen.entry(name.clone()).or_default();
            *count += 1;
            if *count == 1 {
                name
            } else {
                format!("{name}#{count}")
            }
        })
        .collect()
}

/// A condition that kept a sample from agreeing with the one before it.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SettleCondition {
    /// The window's first sample: nothing to compare with.
    FirstSample,
    /// A parity route was opened since the previous sample.
    RouteOpened,
    /// A scene step (key, text, click) was delivered since the previous
    /// sample.
    Input,
    /// Hydration is not complete.
    Hydrating,
    /// The window drew frames since the previous sample.
    Frames,
    /// A feed arrived since the previous sample.
    Feed,
    /// The laid-out regions or named elements moved or changed.
    Elements,
    /// A child surface moved, resized or changed its visible region.
    Surfaces,
    /// Keyboard focus moved.
    Focus,
    /// The prompt's text changed.
    Text,
    /// The published accessibility tree changed (a label, a value, a
    /// node's bounds or state).
    Accessibility,
}

/// Why a window has or has not settled at a sample. It has settled when
/// `streak` reaches `required`; `changed` names what broke the agreement of
/// this sample with the one before (empty while the window holds still and
/// the streak builds).
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SettleReport {
    /// Samples in a row that were quiet and reported what the sample before
    /// reported, this one included.
    pub streak: u32,
    /// The streak a settled window has reached.
    pub required: u32,
    /// Frames the window drew since the previous sample.
    pub frames_since: u64,
    pub changed: Vec<SettleCondition>,
}

/// An interaction a parity capture delivers to the window itself rather
/// than through the platform, so a window in the background takes it: one
/// per capture target interaction, in the harness's JSON (`action` names
/// it).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ParityInput {
    /// Press and release the primary button at window-relative logical px.
    Click { x: f32, y: f32 },
    /// Press and release a key: a DOM `KeyboardEvent.key` name.
    Key {
        key: String,
        #[serde(default)]
        modifiers: Vec<InputModifier>,
    },
    /// Type committed text, one character at a time.
    Type { text: String },
    /// Show `text` as marked (uncommitted) IME text in the focused input.
    ImeCompose { text: String },
    /// Commit `text` in the focused input and end the composition.
    ImeCommit { text: String },
    /// Scroll by `delta_y` px at window-relative logical px with `modifiers`
    /// held (a positive delta moves the content down, as a wheel turned
    /// toward the user does).
    Scroll {
        x: f32,
        y: f32,
        delta_y: f32,
        #[serde(default)]
        modifiers: Vec<InputModifier>,
    },
    /// A trackpad pinch centered at window-relative logical px; `delta` is
    /// the change in magnification (0.1 for 10% larger).
    Pinch { x: f32, y: f32, delta: f32 },
    /// Draw the window into a PNG at the absolute `path`. The frame is
    /// rendered from the window's own scene, so it needs no screen access
    /// and works for a window behind others; native child surfaces (web
    /// views) are not part of the scene and stay blank.
    Capture { path: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputModifier {
    /// The platform's command modifier: Command on macOS, Control elsewhere.
    Primary,
    Shift,
    Alt,
}

/// `modifiers` as this platform holds them.
pub(crate) fn held_modifiers(modifiers: &[InputModifier]) -> gpui::Modifiers {
    let mut held = gpui::Modifiers::default();
    for modifier in modifiers {
        match modifier {
            InputModifier::Primary if cfg!(target_os = "macos") => held.platform = true,
            InputModifier::Primary => held.control = true,
            InputModifier::Shift => held.shift = true,
            InputModifier::Alt => held.alt = true,
        }
    }
    held
}

/// The keystroke for a DOM key name held with `modifiers`, as this platform
/// sends it; `None` for a key name this mapping does not know.
pub(crate) fn keystroke(key: &str, modifiers: &[InputModifier]) -> Option<gpui::Keystroke> {
    let held = held_modifiers(modifiers);
    let named = match key {
        "Escape" => Some("escape"),
        "Enter" => Some("enter"),
        "Tab" => Some("tab"),
        "Backspace" => Some("backspace"),
        "Delete" => Some("delete"),
        "ArrowUp" => Some("up"),
        "ArrowDown" => Some("down"),
        "ArrowLeft" => Some("left"),
        "ArrowRight" => Some("right"),
        " " => Some("space"),
        _ => None,
    };
    let (key, key_char) = match named {
        Some(name) => (name.to_owned(), (name == "space").then(|| " ".to_owned())),
        None => {
            let mut chars = key.chars();
            let (Some(character), None) = (chars.next(), chars.next()) else {
                return None;
            };
            let plain = !held.platform && !held.control && !held.alt;
            (
                character.to_lowercase().to_string(),
                plain.then(|| character.to_string()),
            )
        }
    };
    Some(gpui::Keystroke {
        modifiers: held,
        key,
        key_char,
    })
}

/// What made a window busy since the previous sample (`previous`, its frame
/// count and feed revision), with the frames it drew. A window with none of
/// them was quiet: it produced no frame, received no feed and has hydrated.
/// With no previous sample it is the first one, or the first after an opened
/// route (`route_opened`). A scene step delivered since (`input`) is busy
/// too, before it draws anything.
pub(crate) fn busy_conditions(
    previous: Option<(u64, u64)>,
    route_opened: bool,
    input: bool,
    frames: u64,
    feed_revision: u64,
    hydrated: bool,
) -> (Vec<SettleCondition>, u64) {
    let mut conditions = Vec::new();
    let mut frames_since = 0;
    match previous {
        None if route_opened => conditions.push(SettleCondition::RouteOpened),
        None => conditions.push(SettleCondition::FirstSample),
        Some((previous_frames, previous_feed)) => {
            frames_since = frames.saturating_sub(previous_frames);
            if frames != previous_frames {
                conditions.push(SettleCondition::Frames);
            }
            if feed_revision != previous_feed {
                conditions.push(SettleCondition::Feed);
            }
        }
    }
    if input {
        conditions.push(SettleCondition::Input);
    }
    if !hydrated {
        conditions.push(SettleCondition::Hydrating);
    }
    (conditions, frames_since)
}

/// The run of agreeing samples after one more: it grows while a sample
/// agrees with the one before (no [`SettleCondition`] held), and a sample
/// that does not starts it again.
pub(crate) fn settle_streak(streak: u32, agreed: bool) -> u32 {
    if agreed {
        streak.saturating_add(1)
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settle_report_serializes_with_kebab_case_conditions() {
        use SettleCondition::*;
        let report = SettleReport {
            streak: 0,
            required: 3,
            frames_since: 2,
            changed: vec![
                FirstSample,
                RouteOpened,
                Hydrating,
                Frames,
                Feed,
                Elements,
                Surfaces,
                Focus,
                Text,
                Accessibility,
            ],
        };
        assert_eq!(
            serde_json::to_value(&report).unwrap(),
            serde_json::json!({
                "streak": 0,
                "required": 3,
                "frames_since": 2,
                "changed": [
                    "first-sample", "route-opened", "hydrating", "frames", "feed",
                    "elements", "surfaces", "focus", "text", "accessibility"
                ],
            })
        );
    }

    #[test]
    fn a_late_change_after_an_agreeing_pair_restarts_the_streak() {
        // Two samples agree, then a header's text changes before the third.
        let agreeing = settle_streak(0, true);
        assert_eq!(agreeing, 1);
        let changed = settle_streak(agreeing, false);
        assert_eq!(changed, 0, "what the window reports changed");
        let mut streak = changed;
        for _ in 0..3 {
            streak = settle_streak(streak, true);
        }
        assert_eq!(streak, 3, "three agreeing samples later it has held still");
    }

    #[test]
    fn a_frozen_clock_stands_still_and_sleeps_on_the_clock_beneath() {
        use futures::FutureExt as _;
        let inner = Rc::new(crate::shell::host::ManualClock::new());
        inner.advance(std::time::Duration::from_secs(5));
        let clock = FrozenClock::new(inner.clone(), 1_796_000_000_000, "UTC".into(), "ja".into());
        assert_eq!(clock.monotonic(), Tick(0));
        assert_eq!(clock.unix_millis(), 1_796_000_000_000);
        let environment = clock.environment();
        assert_eq!(
            (environment.timezone.as_str(), environment.locale.as_str()),
            ("UTC", "ja")
        );
        assert_eq!(environment.platform, inner.environment().platform);
        let deadline = clock
            .monotonic()
            .saturating_add(std::time::Duration::from_secs(2));
        let mut sleep = clock.sleep_until(deadline);
        assert!(
            sleep.as_mut().now_or_never().is_none(),
            "two seconds have not passed beneath"
        );
        inner.advance(std::time::Duration::from_secs(2));
        assert!(matches!(
            clock.sleep_until(Tick(0)).now_or_never(),
            Some(Ok(()))
        ));
        assert_eq!(clock.monotonic(), Tick(0), "the tick stays frozen");
    }

    #[test]
    fn repeated_names_are_numbered_in_order() {
        assert_eq!(
            number_repeats(["editor", "html", "editor", "editor"].map(String::from)),
            ["editor", "html", "editor#2", "editor#3"]
        );
    }

    #[test]
    fn gesture_and_capture_steps_read_the_harness_json() {
        let read = |value| serde_json::from_value::<ParityInput>(value).unwrap();
        assert_eq!(
            read(serde_json::json!({
                "action": "scroll", "x": 10.0, "y": 20.0, "delta_y": -40.0,
                "modifiers": ["primary"],
            })),
            ParityInput::Scroll {
                x: 10.0,
                y: 20.0,
                delta_y: -40.0,
                modifiers: vec![InputModifier::Primary],
            }
        );
        assert_eq!(
            read(serde_json::json!({"action": "pinch", "x": 1.0, "y": 2.0, "delta": 0.5})),
            ParityInput::Pinch {
                x: 1.0,
                y: 2.0,
                delta: 0.5
            }
        );
        assert_eq!(
            read(serde_json::json!({"action": "capture", "path": "/tmp/frame.png"})),
            ParityInput::Capture {
                path: "/tmp/frame.png".into()
            }
        );
        let held = held_modifiers(&[InputModifier::Primary, InputModifier::Shift]);
        assert!(held.shift);
        assert_eq!(
            (held.platform, held.control),
            if cfg!(target_os = "macos") {
                (true, false)
            } else {
                (false, true)
            }
        );
    }

    #[test]
    fn scene_steps_read_the_harness_json_and_map_to_keystrokes() {
        let step: ParityInput = serde_json::from_value(
            serde_json::json!({"action": "key", "key": "k", "modifiers": ["primary"]}),
        )
        .unwrap();
        assert_eq!(
            step,
            ParityInput::Key {
                key: "k".into(),
                modifiers: vec![InputModifier::Primary]
            }
        );
        let chord = keystroke("k", &[InputModifier::Primary]).unwrap();
        assert_eq!(chord.key, "k");
        assert_eq!(chord.key_char, None, "a chord types nothing");
        assert_eq!(
            (chord.modifiers.platform, chord.modifiers.control),
            if cfg!(target_os = "macos") {
                (true, false)
            } else {
                (false, true)
            }
        );
        let escape = keystroke("Escape", &[]).unwrap();
        assert_eq!((escape.key.as_str(), escape.key_char), ("escape", None));
        let typed = keystroke("A", &[InputModifier::Shift]).unwrap();
        assert_eq!(
            (typed.key.as_str(), typed.key_char.as_deref()),
            ("a", Some("A"))
        );
        assert_eq!(keystroke("F13", &[]), None);
        assert_eq!(
            serde_json::from_value::<ParityInput>(
                serde_json::json!({"action": "ime_compose", "text": "にほん"})
            )
            .unwrap(),
            ParityInput::ImeCompose {
                text: "にほん".into()
            }
        );
        assert_eq!(
            serde_json::from_value::<ParityInput>(
                serde_json::json!({"action": "click", "x": 12.5, "y": 40.0})
            )
            .unwrap(),
            ParityInput::Click { x: 12.5, y: 40.0 }
        );
        assert!(serde_json::from_value::<ParityInput>(
            serde_json::json!({"action": "route", "route": "/"})
        )
        .is_err());
    }

    #[test]
    fn a_busy_sample_names_what_made_it_busy() {
        use SettleCondition::*;
        assert_eq!(
            busy_conditions(None, false, false, 4, 1, true),
            (vec![FirstSample], 0)
        );
        assert_eq!(
            busy_conditions(None, true, false, 4, 1, true),
            (vec![RouteOpened], 0)
        );
        assert_eq!(
            busy_conditions(Some((4, 1)), false, false, 4, 1, true),
            (vec![], 0)
        );
        assert_eq!(
            busy_conditions(Some((4, 1)), false, false, 9, 1, true),
            (vec![Frames], 5),
            "five frames were drawn"
        );
        assert_eq!(
            busy_conditions(Some((4, 1)), false, false, 4, 2, true),
            (vec![Feed], 0)
        );
        assert_eq!(
            busy_conditions(Some((4, 1)), false, false, 6, 3, false),
            (vec![Frames, Feed, Hydrating], 2)
        );
        assert_eq!(
            busy_conditions(Some((4, 1)), false, true, 4, 1, true),
            (vec![Input], 0),
            "a delivered step is busy before it draws"
        );
    }

    #[test]
    fn what_a_frame_lays_out_is_collected_only_for_the_sampled_window() {
        let sampled = WindowId::from(1);
        let other = WindowId::from(2);
        let bounds = Bounds::new(
            gpui::point(gpui::px(1.), gpui::px(2.)),
            gpui::size(gpui::px(3.), gpui::px(4.)),
        );
        record_surface(sampled, "file-surface", bounds, None);
        assert_eq!(
            take_collected(sampled),
            Collected::default(),
            "nothing is collected before a sample"
        );
        begin_collecting(sampled);
        record_surface(other, "html", bounds, None);
        record_element(other, "composer", bounds);
        record_surface(sampled, "file-surface", bounds, None);
        record_surface(sampled, "file-surface", bounds, None);
        record_element(sampled, "approval-card", bounds);
        record_element(sampled, "approval-card", bounds);
        assert_eq!(take_collected(other), Collected::default());
        assert_eq!(
            take_collected(sampled),
            Collected {
                elements: vec![("approval-card".into(), bounds)],
                surfaces: vec![CollectedSurface {
                    name: "file-surface".into(),
                    bounds,
                    shown: None,
                }],
            }
        );
        assert_eq!(bounds_array(bounds), [1., 2., 3., 4.]);
    }
}
