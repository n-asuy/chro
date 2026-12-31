//! The auxiliary edge window shares the process backend and native session
//! components, while keeping its navigation and hit surfaces independent.

pub mod animation;
pub mod chrome;
pub mod glyphs;
pub mod input;
pub mod language;
pub mod model;
pub mod option_tap;
pub mod preview;
#[cfg(feature = "edge-parity")]
pub mod probe;
pub mod send;
pub mod style;
pub mod voice;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use ui_core::host::{Clock, Tick};

use gpui::{App, WindowHandle};

use crate::shell::ChroShell;

thread_local! {
    static ROUTER: RefCell<model::Attention> = RefCell::new(model::Attention::default());
}

pub const WINDOW_ID: &str = "edge";
static TAKE_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Window-close and switch-to-edge share the original window-taken trigger.
pub fn window_taken() {
    TAKE_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

/// Storage key of the edge toolbar's preferences (side, offset, sounds).
pub const PREFERENCES_KEY: &str = "edge-prefs/v1";

/// The preferences `stored` holds; absent or unreadable bytes mean the
/// defaults.
pub fn stored_preferences(stored: Option<&ui_core::host::StoredValue>) -> model::Preferences {
    model::Preferences::parse(
        &stored
            .and_then(|stored| serde_json::from_slice(&stored.bytes).ok())
            .unwrap_or_default(),
    )
}

/// The preferences every window shares; the first window's `stored` value
/// seeds them. Updating them through `App::update_global` tells the windows
/// that observe them.
pub struct SharedPreferences(pub crate::stored_document::StoredDocument<model::Preferences>);

impl gpui::Global for SharedPreferences {}

impl SharedPreferences {
    pub fn install(
        storage: Rc<dyn ui_core::host::Storage>,
        stored: Option<ui_core::host::StoredValue>,
        cx: &mut App,
    ) -> crate::stored_document::StoredDocument<model::Preferences> {
        if let Some(shared) = cx.try_global::<Self>() {
            return shared.0.clone();
        }
        let document = crate::stored_document::StoredDocument::new(
            storage,
            PREFERENCES_KEY,
            stored_preferences(stored.as_ref()),
            stored.map(|stored| stored.revision),
            encode_preferences,
            cx.foreground_executor().clone(),
        );
        cx.set_global(Self(document.clone()));
        document
    }
}

/// The preferences as stored.
pub fn encode_preferences(prefs: &model::Preferences) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(prefs).map_err(|error| error.to_string())
}

pub fn is_auxiliary(id: &str) -> bool {
    id == WINDOW_ID || id == "edge-capture"
}
/// Routes a task notification to the edge window `edge`, when it shows,
/// or to the system; `true` when the system should show it.
pub fn route(
    edge: Option<WindowHandle<ChroShell>>,
    notification: &crate::task_notifications::TaskNotification,
    session_source: bool,
    cx: &mut App,
) -> bool {
    use crate::task_notifications::TaskNotificationKind;
    let kind = match notification.kind {
        TaskNotificationKind::Completed => model::AttentionKind::Complete,
        TaskNotificationKind::Failed => model::AttentionKind::Failed,
        TaskNotificationKind::InputNeeded => model::AttentionKind::Question,
    };
    let handle = edge;
    let shows =
        handle.is_some_and(|handle| handle.read(cx).is_ok_and(|shell| shell.edge.can_show()));
    let (edge, system) = ROUTER.with(|router| {
        router.borrow_mut().decide(
            &notification.target.task_id,
            kind,
            session_source,
            true,
            shows,
        )
    });
    if edge {
        if let Some(handle) = handle {
            let notification = notification.clone();
            let _ = handle.update(cx, |shell, _window, cx| {
                shell.edge_attention(notification, kind, cx)
            });
        }
    }
    system
}

pub fn end_attention(id: &str, kind: model::AttentionKind) {
    ROUTER.with(|router| router.borrow_mut().end(id, kind));
}

pub fn decide_from_edge(id: &str, kind: model::AttentionKind, shows: bool) -> bool {
    ROUTER.with(|router| router.borrow_mut().decide(id, kind, false, true, shows).0)
}

pub struct State {
    /// The shell's clock; every edge timer reads it.
    pub clock: Rc<dyn Clock>,
    pub started: Tick,
    pub display_scale: f32,
    /// Reached only through [`Self::animate`]. Rust 2021 keeps a borrow made
    /// in an expression alive until the end of the enclosing statement, so a
    /// directly borrowed store panics as soon as the same statement asks for
    /// it again (for example a background and a ring of one tile).
    animations: RefCell<animation::Store>,
    pub slot_growth: animation::SlotGrowth,
    pub capsule_center: Option<f32>,
    pub expanded: bool,
    pub more_open: bool,
    pub hint: bool,
    pub settings_page: Option<model::SettingsPage>,
    pub panel: model::Panel,
    pub panel_presence: model::PanelPresence,
    pub fly_presence: model::Retained<model::SettingsPage>,
    pub preview_presence: model::Retained<String>,
    /// The session list's customize popover while it is open.
    pub customize: Option<model::Customize>,
    pub customize_presence: model::Retained<()>,
    pub panel_boxes: std::rc::Rc<RefCell<std::collections::BTreeMap<String, model::Rect>>>,
    pub pointer: Option<String>,
    pub escape: model::EscapePress,
    pub last_cursor: Option<(f32, f32)>,
    pub delays: model::Delays,
    pub regions: Vec<model::HitRegion>,
    pub measured_regions: std::rc::Rc<RefCell<Vec<model::HitRegion>>>,
    pub measured_boxes: std::rc::Rc<RefCell<Vec<model::HitRegion>>>,
    #[cfg(feature = "edge-parity")]
    pub parity_config: Option<probe::Config>,
    #[cfg(feature = "edge-parity")]
    pub layout_regions: std::rc::Rc<RefCell<Vec<probe::GeometrySample>>>,
    pub press: model::Press,
    pub gestures: option_tap::OptionGestures,
    pub prefs: model::Preferences,
    pub slots: Option<model::Slots>,
    pub database: Option<String>,
    pub database_ready: bool,
    pub slots_hydrated: bool,
    pub hidden: bool,
    pub hidden_at: Option<u64>,
    pub take_generation: u64,
    pub take_seen: u64,
    pub flash_epoch: Option<u64>,
    /// Sessions that were complete in the last observed feed.
    pub completed_sessions: std::collections::HashSet<backend_protocol::TaskId>,
    pub flashes: std::collections::BTreeMap<String, u64>,
    pub pending_hidden: Option<(bool, Tick)>,
    pub talk: model::Talk,
    pub talk_notice_until: Option<u64>,
    pub transcript: Vec<model::TranscriptChunk>,
    pub talk_scroll: gpui::ScrollHandle,
    pub voice: voice::Session,
    pub levels: Vec<f32>,
    pub pending_levels: std::collections::VecDeque<f32>,
    pub level_at: Tick,
    pub notices: model::Notices,
    pub notice_presence: model::NoticePresence,
    pub unread: Vec<String>,
    pub unread_cursor: usize,
    pub last_main_opened: Option<String>,
    pub drag: model::ToolbarDrag,
    /// The toolbar's laid-out height, which bounds how far it can be dragged.
    pub toolbar_height: f32,
    pub help: bool,
    pub capture_open: bool,
    pub preview: Option<String>,
    pub preview_turn: Option<uuid::Uuid>,
    pub preview_rect: Option<model::Rect>,
    pub aim: preview::Aim,
    pub held_list: Option<Vec<model::ListSection>>,
    /// The delegations between the rows each list section shows.
    pub list_trees: Vec<std::rc::Rc<crate::relation_connector::DelegationTree>>,
    pub unfolded: std::collections::BTreeSet<String>,
    pub chime: Option<model::AttentionKind>,
    pub dots: Vec<model::Dot>,
    pub last_frozen: bool,
    /// The latest global input sample the platform delivered.
    pub input: Option<model::Sample>,
    /// How many steps the edge took, for tests that it rests when idle.
    #[cfg(test)]
    pub steps: usize,
}

impl State {
    /// A fresh edge whose timers start now on `clock`, showing `prefs`.
    pub fn new(clock: Rc<dyn Clock>, prefs: model::Preferences) -> Self {
        let now = clock.monotonic();
        Self {
            clock,
            started: now,
            display_scale: 1.0,
            animations: Default::default(),
            slot_growth: Default::default(),
            capsule_center: None,
            expanded: false,
            more_open: false,
            hint: false,
            settings_page: None,
            panel: model::Panel::Closed,
            panel_presence: Default::default(),
            fly_presence: Default::default(),
            preview_presence: Default::default(),
            customize: None,
            customize_presence: Default::default(),
            panel_boxes: Default::default(),
            pointer: None,
            escape: Default::default(),
            last_cursor: None,
            delays: Default::default(),
            regions: Vec::new(),
            measured_regions: Default::default(),
            measured_boxes: Default::default(),
            #[cfg(feature = "edge-parity")]
            parity_config: None,
            #[cfg(feature = "edge-parity")]
            layout_regions: Default::default(),
            press: model::Press::default(),
            gestures: option_tap::OptionGestures::default(),
            prefs,
            slots: None,
            database: None,
            database_ready: false,
            slots_hydrated: false,
            hidden: false,
            hidden_at: None,
            take_generation: 0,
            take_seen: 0,
            flash_epoch: None,
            completed_sessions: Default::default(),
            flashes: Default::default(),
            pending_hidden: None,
            talk: model::Talk::Idle,
            talk_notice_until: None,
            transcript: Vec::new(),
            talk_scroll: Default::default(),
            voice: voice::Session::default(),
            levels: Vec::new(),
            pending_levels: std::collections::VecDeque::new(),
            level_at: now,
            notices: model::Notices::default(),
            notice_presence: model::NoticePresence::default(),
            unread: Vec::new(),
            unread_cursor: 0,
            last_main_opened: None,
            drag: model::ToolbarDrag::default(),
            toolbar_height: 0.0,
            help: false,
            capture_open: false,
            preview: None,
            preview_turn: None,
            preview_rect: None,
            aim: preview::Aim::default(),
            held_list: None,
            list_trees: Vec::new(),
            unfolded: Default::default(),
            chime: None,
            dots: Vec::new(),
            last_frozen: false,
            input: None,
            #[cfg(test)]
            steps: 0,
        }
    }

    /// Whether something changes with time alone: a delay, a resting
    /// pointer, a notice, talk feedback, a flash, a presence change or its
    /// fade, a held Option key, a queued sound or voice event. The edge
    /// steps until none is left.
    pub fn has_timed_work(&self) -> bool {
        #[cfg(feature = "edge-parity")]
        if self.parity_config.is_some() {
            return true;
        }
        self.since_start() < Duration::from_millis(40)
            || self.pending_hidden.is_some()
            || (self.hidden && self.can_paint())
            || !self.flashes.is_empty()
            || self.delays.armed()
            || self.aim.pending()
            || self.notices.pending()
            || !matches!(self.talk, model::Talk::Idle)
            || self.gestures.option_down()
            || self.chime.is_some()
            || self.voice.has_events()
    }
}

impl State {
    /// Runs `f` with exclusive access to the animation store. The borrow ends
    /// when this returns, so calls may appear anywhere in one expression.
    pub fn animate<R>(&self, f: impl FnOnce(&mut animation::Store) -> R) -> R {
        f(&mut self.animations.borrow_mut())
    }
    /// Current slot heights; growth state advances with the shared store.
    pub fn slot_heights(&mut self, ids: &[String], expanded: bool) -> Vec<f32> {
        let now = self.now();
        self.slot_growth
            .heights(ids, expanded, now, &mut self.animations.borrow_mut())
    }
    /// CSS animation names change with status; both tile and tab rings stay
    /// mounted during a capsule morph, so their phases survive that morph.
    /// The retained ring leaves own their paint-only frames, so sampling a
    /// ring never keeps the edge view rendering.
    pub fn ring_timeline(
        &self,
        id: &str,
        status: model::Status,
        tab: bool,
    ) -> crate::motion::ambient::PaintTimeline {
        let duration = match status {
            model::Status::Waiting => "ring-breathe",
            model::Status::Running => "ring-orbit",
            _ => return crate::motion::ambient::PaintTimeline::frozen(0.0),
        };
        let phase = self.animate(|a| {
            let key = format!("ring/{id}/{}", if tab { "tab" } else { "tile" });
            a.offscreen_cycle_with_delay(&key, &format!("{status:?}"), duration, 0.0)
        });
        self.paint_timeline(phase * animation::ms(duration))
    }
    /// A timeline at `sampled_ms` in this frame; see [`Self::paint_clock`].
    pub fn paint_timeline(&self, sampled_ms: f64) -> crate::motion::ambient::PaintTimeline {
        crate::motion::ambient::PaintTimeline::new(sampled_ms, self.paint_clock(), &self.clock)
    }
    /// The instant of this frame's animation clock while the edge paints on
    /// the live clock, so timelines keep running on retained frames. `None`
    /// (paused, fixed parity clock, or not painting) freezes them.
    pub fn paint_clock(&self) -> Option<Tick> {
        #[cfg(feature = "edge-parity")]
        if self.parity_config.is_some() {
            return None;
        }
        if self.animate(|a| a.paused) || !self.can_paint() {
            return None;
        }
        let now_ms = self.animate(|a| a.now());
        Some(
            self.started
                .saturating_add(std::time::Duration::from_secs_f64(now_ms / 1000.0)),
        )
    }
    pub fn take_generation(&mut self) {
        let generation = TAKE_GENERATION.load(std::sync::atomic::Ordering::Relaxed);
        if generation != self.take_seen {
            if !self.expanded {
                self.take_generation = generation;
            }
            self.take_seen = generation;
        }
        if self.expanded {
            self.take_generation = 0;
        }
    }
    /// A new stream snapshot is a baseline; completion flashes do not depend
    /// on notification preferences, whether the edge is visible, or read state.
    /// Returns the sessions that just completed; the caller flashes them with
    /// [`Self::flash`], at once or once it knows the run is worth telling.
    pub fn observe_flashes(
        &mut self,
        tasks: &[backend_protocol::Task],
        epoch: u64,
    ) -> Vec<backend_protocol::TaskId> {
        let live = self.flash_epoch == Some(epoch);
        let previous = std::mem::take(&mut self.completed_sessions);
        let mut completed = Vec::new();
        for task in tasks {
            if task.status == backend_protocol::TaskStatus::Completed
                && self.completed_sessions.insert(task.id)
                && live
                && !previous.contains(&task.id)
            {
                completed.push(task.id);
            }
        }
        let now = self.now();
        self.flashes
            .retain(|_, at| now.saturating_sub(*at) < crate::edge::animation::FLASH_MS);
        self.flash_epoch = Some(epoch);
        completed
    }

    /// Flash a session's capsule dot for its completion.
    pub fn flash(&mut self, task: backend_protocol::TaskId) {
        let now = self.now();
        self.flashes.insert(task.to_string(), now);
    }
    pub fn can_paint(&self) -> bool {
        !self.capture_open
            && (!self.hidden
                || self
                    .hidden_visibility_age()
                    .is_some_and(|age| age < animation::ms("chrome-move")))
    }
    fn hidden_visibility_age(&self) -> Option<f64> {
        self.hidden_at.map(|at| {
            self.animate(|a| {
                a.elapsed(
                    "finite/root/visibility",
                    self.now().saturating_sub(at) as f64,
                )
            })
        })
    }
    #[cfg(any(test, feature = "edge-parity"))]
    pub fn visibility_snapshot(&self) -> Option<serde_json::Value> {
        self.hidden_visibility_age().map(|age| {
            serde_json::json!({
                "kind":"discrete-state-gate", "age_ms":age, "duration_ms":0.0,
                "delay_ms":animation::ms("chrome-move"), "curve":"Linear",
                "from":1.0, "to":0.0, "value":if self.can_paint(){1.0}else{0.0},
                "iterations":1, "fill":"backwards",
            })
        })
    }
    pub fn frame_demand(&self) -> animation::FrameDemand {
        // Keep finite hide motion until CSS visibility closes. Invisible
        // timelines retain their epoch and catch up when real input returns.
        if self.can_paint() {
            self.animate(|a| a.frame_demand())
        } else {
            animation::FrameDemand::Idle
        }
    }
    pub fn can_show(&self) -> bool {
        !self.hidden && !self.capture_open
    }
    pub fn animation_now(&self) -> f64 {
        #[cfg(feature = "edge-parity")]
        if let Some(config) = &self.parity_config {
            return config.clock_ms as f64;
        }
        self.since_start().as_secs_f64() * 1000.0
    }
    /// Time since the edge started, on the shell's clock.
    pub fn since_start(&self) -> Duration {
        self.clock
            .monotonic()
            .saturating_duration_since(self.started)
    }
    pub fn now(&self) -> u64 {
        #[cfg(feature = "edge-parity")]
        if let Some(config) = &self.parity_config {
            return config.clock_ms;
        }
        self.since_start().as_millis() as u64
    }
    pub fn settle_presence(&mut self, hidden: bool) -> bool {
        if self.hidden == hidden {
            self.pending_hidden = None;
            return false;
        }
        match self.pending_hidden {
            Some((pending, at))
                if pending == hidden
                    && self.clock.monotonic().saturating_duration_since(at)
                        >= Duration::from_millis(150) =>
            {
                self.hidden = hidden;
                self.hidden_at = hidden.then(|| self.now());
                self.pending_hidden = None;
                if hidden {
                    self.fold();
                }
                true
            }
            Some((pending, _)) if pending == hidden => false,
            _ => {
                self.pending_hidden = Some((hidden, self.clock.monotonic()));
                false
            }
        }
    }
    pub fn set_talk(&mut self, talk: model::Talk) {
        self.talk_notice_until = matches!(talk, model::Talk::Notice(_))
            .then(|| self.now() + model::TALK_NOTICE_SHOWN_MS);
        self.talk = talk;
    }
    pub fn advance_talk(&mut self, now: u64) -> bool {
        let expired = self.talk.feedback_expired(now, self.talk_notice_until);
        if expired {
            self.set_talk(model::Talk::Idle);
            self.delays.schedule_collapse(now);
        }
        expired
    }
    pub fn dismiss_panel(&mut self) {
        self.panel = model::Panel::Closed;
        self.preview = None;
        self.preview_turn = None;
        self.preview_rect = None;
        self.settings_page = None;
        self.more_open = false;
        self.customize = None;
        self.aim = preview::Aim::default();
        self.delays.keep_hover();
        self.delays.schedule_collapse(self.now());
    }
    /// A press that began outside the edge. Hover-born panels give way, and
    /// so does the list's customize menu; a pinned panel stays open.
    /// Returns whether anything closed.
    pub fn press_outside(&mut self) -> bool {
        if self.panel.pinned() {
            return self.customize.take().is_some();
        }
        self.dismiss_panel();
        true
    }
    /// A press that began on the edge region `id`. A press on a hover-born
    /// panel keeps it: the list stops following the pointer, and a peek asks
    /// to become its session's card (the returned id).
    pub fn press_on_edge(&mut self, id: &str) -> Option<String> {
        if !model::on_transient_surface(&self.panel, id) {
            return None;
        }
        match &mut self.panel {
            model::Panel::Peek(session) => Some(session.clone()),
            model::Panel::List { held } => {
                *held = true;
                self.delays.keep_hover();
                None
            }
            _ => None,
        }
    }
    pub fn open_panel(&mut self, panel: model::Panel) {
        self.expanded = true;
        self.hint = false;
        self.preview = None;
        self.settings_page = None;
        self.customize = None;
        self.help = false;
        self.more_open = panel == model::Panel::Settings;
        self.panel = panel;
        self.delays.clear();
    }
    pub fn fold(&mut self) {
        self.delays.clear();
        if !self.talk.active() {
            self.talk = model::Talk::Idle;
        }
        self.expanded = false;
        self.more_open = false;
        self.settings_page = None;
        self.panel = model::Panel::Closed;
        self.help = false;
        self.customize = None;
        self.preview = None;
        self.preview_turn = None;
        self.preview_rect = None;
        self.aim = preview::Aim::default();
    }
}

/// An edge on a clock that moves only when the test advances it.
#[cfg(test)]
pub(crate) fn test_state() -> State {
    State::new(
        Rc::new(crate::shell::host::ManualClock::new()),
        stored_preferences(None),
    )
}

#[cfg(test)]
mod press_tests {
    use super::*;
    use model::Panel;

    fn opened(panel: Panel) -> State {
        let mut state = test_state();
        state.open_panel(panel);
        state
    }

    #[test]
    fn a_press_elsewhere_leaves_every_panel_the_user_opened() {
        for panel in [
            Panel::Session("a".into()),
            Panel::NewSession(None),
            Panel::Unread,
            Panel::List { held: true },
            Panel::Settings,
        ] {
            let mut state = opened(panel.clone());
            assert!(!state.press_outside(), "{panel:?}");
            assert_eq!(state.panel, panel);
            assert!(state.expanded);
        }
    }

    #[test]
    fn a_press_elsewhere_closes_hover_born_panels_and_the_bare_toolbar() {
        for panel in [
            Panel::Peek("a".into()),
            Panel::List { held: false },
            Panel::Closed,
        ] {
            let mut state = opened(panel.clone());
            assert!(state.press_outside(), "{panel:?}");
            assert_eq!(state.panel, Panel::Closed);
        }
    }

    #[test]
    fn a_press_elsewhere_closes_the_customize_menu_but_not_its_list() {
        let mut state = opened(Panel::List { held: true });
        state.customize = Some(model::Customize::default());
        assert!(state.press_outside());
        assert_eq!(state.customize, None);
        assert_eq!(state.panel, Panel::List { held: true });
    }

    #[test]
    fn a_press_inside_a_hovered_list_pins_it() {
        for id in ["panel", "row:a", "customize", "control:customize/show"] {
            let mut state = opened(Panel::List { held: false });
            state.delays.leave_hover(0);
            assert_eq!(state.press_on_edge(id), None, "{id}");
            assert_eq!(state.panel, Panel::List { held: true }, "{id}");
            assert!(!state.delays.poll(10_000, true, false).close_hover);
        }
    }

    #[test]
    fn a_press_inside_a_peek_asks_for_its_card() {
        let mut state = opened(Panel::Peek("a".into()));
        assert_eq!(state.press_on_edge("panel"), Some("a".into()));
    }

    #[test]
    fn the_toolbar_controls_that_open_a_panel_keep_their_own_clicks() {
        // The list button toggles the list and a tile opens its card; pinning
        // on the press first would turn those clicks into closes.
        let mut list = opened(Panel::List { held: false });
        assert_eq!(list.press_on_edge("all"), None);
        assert_eq!(list.panel, Panel::List { held: false });
        let mut peek = opened(Panel::Peek("a".into()));
        assert_eq!(peek.press_on_edge("tile:a"), None);
        let mut card = opened(Panel::Session("a".into()));
        assert_eq!(card.press_on_edge("panel"), None);
        assert_eq!(card.panel, Panel::Session("a".into()));
    }
}

#[cfg(test)]
mod css_visibility_tests {
    use super::*;
    #[test]
    fn one_expression_may_reach_the_animation_store_repeatedly() {
        // A tile computes its background and its ring in one builder chain.
        let state = test_state();
        let background = state.animate(|a| {
            a.transition_precise(
                "finite/tile/all/background",
                0.07,
                0.07,
                animation::Timing::new("row-hover", animation::Curve::EdgeOut),
            )
        }) + state
            .ring_timeline("all", model::Status::Running, false)
            .sampled_ms();
        assert!(background.is_finite());
    }

    #[test]
    fn invisible_edge_stops_ticks_after_its_hide_transition_and_keeps_cycle_phase() {
        let mut state = State {
            hidden: true,
            hidden_at: Some(0),
            ..test_state()
        };
        // An infinite animation sampled by the view keeps the view clock
        // running. Rings sample on retained paint instead (see chrome.rs).
        let view_cycle = |state: &State| {
            state.animate(|a| a.cycle("cycle/test/view", "mounted", "spin"));
        };
        state.animate(|a| a.begin_frame(0));
        view_cycle(&state);
        state.animate(|a| {
            a.elapsed_overrides
                .insert("finite/root/visibility".into(), 419.0)
        });
        assert_eq!(state.frame_demand(), animation::FrameDemand::Ambient);
        state.animate(|a| {
            a.elapsed_overrides
                .insert("finite/root/visibility".into(), 420.0)
        });
        assert_eq!(state.frame_demand(), animation::FrameDemand::Idle);
        state.animate(|a| a.begin_frame(900));
        let hidden_ring = state.ring_timeline("running", model::Status::Running, false);
        assert!(
            !hidden_ring.is_running(),
            "a hidden edge must not paint its ring"
        );
        state.hidden = false;
        let shown_ring = state.ring_timeline("running", model::Status::Running, false);
        assert_eq!(hidden_ring.sampled_ms(), shown_ring.sampled_ms());
        assert!(shown_ring.is_running());
        view_cycle(&state);
        assert_eq!(state.frame_demand(), animation::FrameDemand::Ambient);
        state.capture_open = true;
        assert_eq!(state.frame_demand(), animation::FrameDemand::Idle);
    }

    #[test]
    fn hidden_root_retains_layout_until_the_css_visibility_delay_ends() {
        let mut state = test_state();
        state.hidden = true;
        state.hidden_at = Some(state.now());
        for (age, visible) in [(0.0, true), (419.999, true), (420.0, false)] {
            state.animate(|a| {
                a.elapsed_overrides
                    .insert("finite/root/visibility".into(), age)
            });
            assert_eq!(state.can_paint(), visible);
            let sample = state.visibility_snapshot().unwrap();
            assert_eq!(sample["age_ms"], age);
            assert_eq!(sample["delay_ms"], 420.0);
            assert_eq!(sample["value"], if visible { 1.0 } else { 0.0 });
        }
    }
}

#[cfg(test)]
mod completion_flash_tests {
    use super::*;
    use backend_protocol::{ProjectId, Task, TaskId, TaskStatus};
    use chrono::TimeZone as _;
    use uuid::Uuid;

    fn task(seed: u128, status: TaskStatus) -> Task {
        let at = chrono::Utc.with_ymd_and_hms(2026, 6, 1, 0, 0, 0).unwrap();
        Task {
            title_pinned: false,
            id: TaskId::from_uuid(Uuid::from_u128(seed)),
            slug: None,
            project_id: ProjectId::from_uuid(Uuid::from_u128(1)),
            parent_task_id: None,
            title: format!("task {seed}"),
            home_dir: None,
            icon: None,
            archived_at: None,
            description: None,
            status,
            due_at: None,
            branch: None,
            worktree_path: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            created_at: at,
            updated_at: at,
            sort_order: 0,
            last_executor: None,
            last_summary: None,
            forked_from_title: None,
            delegated_from_title: None,
            delegated_from_id: None,
            note: None,
            merge_state: None,
            archive_reason: None,
        }
    }

    #[test]
    fn a_session_flashes_once_when_it_completes_after_the_baseline() {
        let mut state = test_state();
        let running = [
            task(1, TaskStatus::InProgress),
            task(2, TaskStatus::Completed),
        ];
        assert!(state.observe_flashes(&running, 7).is_empty(), "baseline");

        let done = [
            task(1, TaskStatus::Completed),
            task(2, TaskStatus::Completed),
        ];
        assert_eq!(state.observe_flashes(&done, 7), vec![done[0].id]);
        assert!(state.observe_flashes(&done, 7).is_empty());
    }

    #[test]
    fn a_new_stream_epoch_is_a_baseline() {
        let mut state = test_state();
        state.observe_flashes(&[task(1, TaskStatus::InProgress)], 1);
        assert!(state
            .observe_flashes(&[task(1, TaskStatus::Completed)], 2)
            .is_empty());
    }

    #[test]
    fn a_session_that_leaves_the_feed_is_forgotten() {
        let mut state = test_state();
        state.observe_flashes(&[task(1, TaskStatus::Completed)], 1);
        state.observe_flashes(&[], 1);
        let back = [task(1, TaskStatus::Completed)];
        assert_eq!(state.observe_flashes(&back, 1), vec![back[0].id]);
    }

    #[test]
    fn observation_is_linear_in_the_number_of_sessions() {
        // A live profile holds thousands of sessions and every feed update is
        // observed on the UI thread. A pairwise comparison of 20,000 sessions
        // takes minutes in a test build; a linear pass takes milliseconds.
        let mut state = test_state();
        let tasks = (0..20_000)
            .map(|seed| task(seed, TaskStatus::Completed))
            .collect::<Vec<_>>();
        let started = std::time::Instant::now();
        state.observe_flashes(&tasks, 1);
        state.observe_flashes(&tasks[1..], 1);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "observing 20,000 sessions took {:?}",
            started.elapsed()
        );
    }
}
