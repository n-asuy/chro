//! Window-independent edge behavior. Time is supplied by the caller so
//! pointer, persistence, and notification races can be tested without AppKit.

use std::collections::{BTreeMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};

pub const SLOT_COUNT: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Waiting,
    Running,
    Done,
    Idle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dot {
    pub id: String,
    pub status: Status,
    pub awaiting_input: bool,
    pub updated: i64,
    pub viewed: Option<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Join {
    Waiting,
    Running,
    Done,
}

impl Dot {
    fn join(&self) -> Option<Join> {
        if self.status == Status::Idle {
            None
        } else if self.awaiting_input {
            Some(Join::Waiting)
        } else if self.status == Status::Running {
            Some(Join::Running)
        } else {
            Some(Join::Done)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Slots {
    pub slots: Vec<String>,
    #[serde(default)]
    pub line: BTreeMap<String, Join>,
}

impl Slots {
    pub fn parse(value: &serde_json::Value) -> Option<Self> {
        let mut seen = HashSet::new();
        let slots = value.get("slots")?.as_array()?;
        if slots.iter().any(|id| !id.is_string()) {
            return None;
        }
        let slots = slots
            .iter()
            .filter_map(|id| id.as_str())
            .filter(|id| seen.insert((*id).to_owned()))
            .take(SLOT_COUNT)
            .map(str::to_owned)
            .collect();
        let line = value
            .get("line")
            .and_then(serde_json::Value::as_object)
            .into_iter()
            .flatten()
            .filter_map(|(id, join)| {
                serde_json::from_value(join.clone())
                    .ok()
                    .map(|join| (id.clone(), join))
            })
            .collect();
        Some(Self { slots, line })
    }

    /// Reading changes the ring, never the slot. New arrivals may replace
    /// the longest-unviewed read member; an actual question may additionally
    /// replace the oldest result, then the oldest running member.
    pub fn next(previous: Option<&Self>, dots: &[Dot], frozen: bool, listed: &[String]) -> Self {
        let by_id = dots
            .iter()
            .map(|dot| (dot.id.as_str(), dot))
            .collect::<BTreeMap<_, _>>();
        let mut slots = if let Some(previous) = previous {
            previous
                .slots
                .iter()
                .filter(|id| by_id.contains_key(id.as_str()))
                .cloned()
                .collect()
        } else {
            let mut first = dots
                .iter()
                .filter(|dot| listed.contains(&dot.id))
                .collect::<Vec<_>>();
            first.sort_by_key(|dot| (dot.status as u8, std::cmp::Reverse(dot.updated)));
            first
                .into_iter()
                .take(SLOT_COUNT)
                .map(|dot| dot.id.clone())
                .collect::<Vec<_>>()
        };
        if let Some(previous) = previous {
            if frozen {
                return Self {
                    slots,
                    line: previous.line.clone(),
                };
            }
            let mut outside = dots
                .iter()
                .filter(|dot| dot.join().is_some() && !slots.contains(&dot.id))
                .collect::<Vec<_>>();
            outside.sort_by_key(|dot| dot.updated);
            let mut ranked = outside.clone();
            ranked.sort_by_key(|dot| !dot.awaiting_input);
            let mut joined = ranked
                .iter()
                .take(SLOT_COUNT.saturating_sub(slots.len()))
                .map(|dot| dot.id.clone())
                .collect::<HashSet<_>>();
            slots.extend(
                outside
                    .iter()
                    .filter(|dot| joined.contains(&dot.id))
                    .map(|dot| dot.id.clone()),
            );
            for dot in ranked {
                if joined.contains(&dot.id) || previous.line.get(&dot.id).copied() == dot.join() {
                    continue;
                }
                let members = slots
                    .iter()
                    .filter_map(|id| by_id.get(id.as_str()).copied())
                    .filter(|member| !joined.contains(&member.id))
                    .collect::<Vec<_>>();
                let read = members
                    .iter()
                    .copied()
                    .filter(|member| member.status == Status::Idle)
                    .min_by_key(|member| (member.viewed.unwrap_or(0), member.updated));
                let leaving = read.or_else(|| {
                    dot.awaiting_input
                        .then(|| {
                            members
                                .iter()
                                .copied()
                                .filter(|member| member.join() == Some(Join::Done))
                                .min_by_key(|member| member.updated)
                                .or_else(|| {
                                    members
                                        .iter()
                                        .copied()
                                        .filter(|member| member.join() == Some(Join::Running))
                                        .min_by_key(|member| member.updated)
                                })
                        })
                        .flatten()
                });
                if let Some(leaving) = leaving {
                    let index = slots
                        .iter()
                        .position(|id| id == &leaving.id)
                        .expect("member has a slot");
                    slots[index] = dot.id.clone();
                    joined.insert(dot.id.clone());
                }
            }
        }
        let line = dots
            .iter()
            .filter(|dot| !slots.contains(&dot.id))
            .filter_map(|dot| dot.join().map(|join| (dot.id.clone(), join)))
            .collect();
        Self { slots, line }
    }
}

pub fn slots_key(database: &str) -> String {
    format!("edge-toolbar:capsule-slots:v1:{database}")
}

pub fn next_needs_user<'a>(ids: &'a [String], last: Option<&str>) -> Option<&'a str> {
    if ids.is_empty() {
        return None;
    }
    let index = last
        .and_then(|last| ids.iter().position(|id| id == last))
        .map(|index| (index + 1) % ids.len())
        .unwrap_or(0);
    Some(ids[index].as_str())
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Preferences {
    pub side: Side,
    pub edge_y: f32,
    pub play_sounds: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            side: Side::default(),
            edge_y: 0.0,
            play_sounds: true,
        }
    }
}

impl Preferences {
    pub fn parse(value: &serde_json::Value) -> Self {
        Self {
            side: value
                .get("side")
                .and_then(|side| Side::deserialize(side).ok())
                .unwrap_or_default(),
            edge_y: value
                .get("edgeY")
                .and_then(serde_json::Value::as_f64)
                .filter(|offset| offset.is_finite() && offset.abs() <= f32::MAX as f64)
                .unwrap_or(0.0) as f32,
            play_sounds: value
                .get("playSounds")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
        }
    }
}

pub fn clamp_y(offset: f32, frame: f32, toolbar: f32) -> f32 {
    let room = (frame / 2.0 - toolbar / 2.0 - 8.0).max(0.0);
    if offset.is_finite() {
        offset.clamp(-room, room).round()
    } else {
        0.0
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Panel {
    #[default]
    Closed,
    Session(String),
    NewSession(Option<String>),
    Peek(String),
    Unread,
    List {
        held: bool,
    },
    Settings,
}

/// Each original PanelFrame has independent retained exit presence. Changing
/// its content while open does not restart its entrance.
#[derive(Clone, Debug)]
pub struct PanelLayer {
    pub slot: &'static str,
    pub shown: Panel,
    pub on: bool,
    closed_at: Option<u64>,
}
impl PanelLayer {
    pub fn quick(&self) -> bool {
        self.slot != "card"
    }
}
#[derive(Default)]
pub struct PanelPresence {
    layers: BTreeMap<&'static str, PanelLayer>,
}
impl PanelPresence {
    pub fn contains(&self, slot: &str) -> bool {
        self.layers.contains_key(slot)
    }
    pub fn update(&mut self, wanted: &Panel, now: u64) -> Vec<PanelLayer> {
        let slot = match wanted {
            Panel::Closed => None,
            Panel::Session(_) | Panel::Unread | Panel::NewSession(_) => Some("card"),
            Panel::Peek(_) => Some("peek"),
            Panel::List { .. } => Some("list"),
            Panel::Settings => Some("settings-menu"),
        };
        for (key, layer) in &mut self.layers {
            if Some(*key) != slot && layer.on {
                layer.on = false;
                layer.closed_at = Some(now);
            }
        }
        if let Some(slot) = slot {
            self.layers.insert(
                slot,
                PanelLayer {
                    slot,
                    shown: wanted.clone(),
                    on: true,
                    closed_at: None,
                },
            );
        }
        self.layers.retain(|_, layer| {
            layer.closed_at.is_none_or(|at| {
                now.saturating_sub(at)
                    < super::animation::ms(if layer.quick() {
                        "panel-quick-move"
                    } else {
                        "panel-move"
                    }) as u64
            })
        });
        self.layers.values().cloned().collect()
    }
}

/// Retain the last flyout/preview value through its independent exit.
pub struct Retained<T> {
    pub drawn: Option<T>,
    pub on: bool,
    closed_at: Option<u64>,
}
impl<T> Default for Retained<T> {
    fn default() -> Self {
        Self {
            drawn: None,
            on: false,
            closed_at: None,
        }
    }
}
impl<T: Clone> Retained<T> {
    pub fn update(&mut self, wanted: Option<T>, now: u64) {
        if let Some(value) = wanted {
            self.drawn = Some(value);
            self.on = true;
            self.closed_at = None;
        } else if self.on {
            self.on = false;
            self.closed_at = Some(now);
        } else if self.closed_at.is_some_and(|at| {
            now.saturating_sub(at) >= super::animation::ms("panel-quick-move") as u64
        }) {
            self.drawn = None;
            self.closed_at = None;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    Look,
    Language,
    VoiceModel,
}

impl SettingsPage {
    pub const ALL: [Self; 3] = [Self::Look, Self::Language, Self::VoiceModel];

    /// The page's name in element ids, hit targets and animation keys.
    pub fn key(self) -> &'static str {
        match self {
            Self::Look => "look",
            Self::Language => "language",
            Self::VoiceModel => "voice-model",
        }
    }

    /// The page a `settings:<key>` hit target opens.
    pub fn from_hit(hit: &str) -> Option<Self> {
        let key = hit.strip_prefix("settings:")?;
        Self::ALL.into_iter().find(|page| page.key() == key)
    }
}

#[derive(Clone)]
pub struct ListSection {
    pub key: String,
    pub label: String,
    pub header: ListHeader,
    /// Where the heading's new-session button starts a session; `None` for
    /// the general chats.
    pub project: Option<String>,
    pub ids: Vec<String>,
    pub preview: Vec<String>,
    /// Where each row sits in its delegation tree, as on the left panel.
    pub nesting: std::collections::HashMap<String, crate::session_rows::SessionNesting>,
}

/// How a list section is headed, as in the left panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListHeader {
    /// A project: its folder, tinted with the project's badge color.
    Project { badge_color: Option<String> },
    /// A small muted caption: Pinned, Chats, or a status/date/place group.
    Caption,
}

impl ListHeader {
    /// A project heading carries a folder and a row-sized name, so it takes a
    /// row's height: its name then sits one row pitch above the first row, as
    /// rows sit from each other. A caption is a small label hugging its rows.
    pub fn height(&self) -> f32 {
        match self {
            Self::Project { .. } => super::style::LIST_ROW_HEIGHT,
            Self::Caption => super::style::LIST_CAPTION_HEIGHT,
        }
    }

    /// Where the first row under the heading sits, relative to the list gap.
    pub fn first_row_offset(&self) -> f32 {
        match self {
            Self::Project { .. } => 0.0,
            Self::Caption => -1.0,
        }
    }
}

/// The list's customize popover: its main items, or one submenu.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Customize {
    pub submenu: Option<crate::sidebar_view::CustomizeSubmenu>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Session(String),
    NewSession(Option<String>),
}

impl Panel {
    pub fn target(&self, unread: Option<&str>) -> Target {
        match self {
            Self::Session(id) => Target::Session(id.clone()),
            Self::NewSession(project) => Target::NewSession(project.clone()),
            Self::Unread => unread
                .map(|id| Target::Session(id.into()))
                .unwrap_or(Target::NewSession(None)),
            _ => Target::NewSession(None),
        }
    }

    pub fn transient(&self) -> bool {
        matches!(self, Self::Peek(_) | Self::List { held: false })
    }
    /// A panel the user asked for (a click, a key, a gesture). It stays until
    /// they close it (Esc, ⌘W, its close control, or its toolbar button
    /// again), so they can work in another app beside it.
    pub fn pinned(&self) -> bool {
        *self != Self::Closed && !self.transient()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Talk {
    #[default]
    Idle,
    Starting(Target),
    Listening {
        target: Target,
        text: String,
    },
    Sent {
        text: String,
        title: String,
        until: u64,
    },
    Notice(String),
}

impl Talk {
    pub fn active(&self) -> bool {
        matches!(self, Self::Starting(_) | Self::Listening { .. })
    }

    pub fn feedback_expired(&self, now: u64, notice_until: Option<u64>) -> bool {
        match self {
            Self::Sent { until, .. } => now >= *until,
            Self::Notice(_) => notice_until.is_some_and(|at| now >= at),
            _ => false,
        }
    }
    pub fn begin(&mut self, target: Target) -> bool {
        if self.active() {
            return false;
        }
        *self = Self::Starting(target);
        true
    }

    pub fn started(&mut self) {
        if let Self::Starting(target) = self {
            *self = Self::Listening {
                target: target.clone(),
                text: String::new(),
            };
        }
    }

    pub fn hear(&mut self, next: String) {
        if let Self::Listening { text, .. } = self {
            *text = next;
        }
    }

    pub fn end(&mut self, final_text: &str) -> Option<(Target, String)> {
        let state = std::mem::take(self);
        match state {
            Self::Listening { target, text } => {
                let text = if final_text.trim().is_empty() {
                    text.trim()
                } else {
                    final_text.trim()
                };
                (!text.is_empty()).then(|| (target, text.into()))
            }
            Self::Starting(_) => None,
            state => {
                *self = state;
                None
            }
        }
    }
}

/// Transcript pieces preserve their keys while the recognizer's common prefix
/// survives, so only newly appended/revised text mounts a word-in animation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptChunk {
    pub key: u64,
    pub text: String,
}

pub fn next_chunks(chunks: &[TranscriptChunk], text: &str) -> Vec<TranscriptChunk> {
    let shown = chunks.iter().map(|c| c.text.as_str()).collect::<String>();
    let kept = shown
        .chars()
        .zip(text.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum::<usize>();
    let mut used = 0;
    let mut out = Vec::new();
    for chunk in chunks {
        if used >= kept {
            break;
        }
        let end = (kept - used).min(chunk.text.len());
        out.push(TranscriptChunk {
            key: chunk.key,
            text: chunk.text[..end].into(),
        });
        used += end;
    }
    if kept < text.len() {
        out.push(TranscriptChunk {
            key: chunks.iter().map(|c| c.key).max().map_or(0, |key| key + 1),
            text: text[kept..].into(),
        });
    }
    out
}

#[cfg(test)]
mod preference_tests {
    use super::*;
    #[test]
    fn the_edge_starts_on_the_left_until_a_side_is_stored() {
        assert_eq!(Preferences::default().side, Side::Left);
        assert_eq!(Preferences::parse(&serde_json::json!({})).side, Side::Left);
        assert_eq!(
            Preferences::parse(&serde_json::json!({ "side": "top" })).side,
            Side::Left
        );
    }
    #[test]
    fn a_stored_side_wins_over_the_default() {
        assert_eq!(
            Preferences::parse(&serde_json::json!({ "side": "right" })).side,
            Side::Right
        );
        assert_eq!(
            Preferences::parse(&serde_json::json!({ "side": "left" })).side,
            Side::Left
        );
    }
}

#[cfg(test)]
mod transcript_tests {
    use super::*;
    #[test]
    fn append_and_revision_keep_only_the_common_prefix_animation_keys() {
        let first = next_chunks(&[], "お願い");
        let next = next_chunks(&first, "お願いします");
        assert_eq!(
            next,
            vec![
                TranscriptChunk {
                    key: 0,
                    text: "お願い".into()
                },
                TranscriptChunk {
                    key: 1,
                    text: "します".into()
                }
            ]
        );
        assert_eq!(
            next_chunks(&next, "お願いです"),
            vec![
                TranscriptChunk {
                    key: 0,
                    text: "お願い".into()
                },
                TranscriptChunk {
                    key: 2,
                    text: "です".into()
                }
            ]
        );
        assert!(next_chunks(&next, "").is_empty());
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    #[cfg(any(target_os = "macos", test))]
    pub fn between(a: (f32, f32), b: (f32, f32)) -> Self {
        Self {
            x: a.0.min(b.0),
            y: a.1.min(b.1),
            width: (a.0 - b.0).abs(),
            height: (a.1 - b.1).abs(),
        }
    }
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }
    #[cfg(any(target_os = "macos", test))]
    pub fn valid_pick(self) -> bool {
        self.width >= 8.0 && self.height >= 8.0
    }
}

#[derive(Clone, Debug)]
pub struct HitRegion {
    pub rect: Rect,
    pub id: String,
}

/// The topmost region under `point`. Regions are listed in paint order (the
/// window's fixed surfaces first, then everything measured while painting),
/// so a row beats the panel it sits in and a popover beats the rows under it.
pub fn hit(regions: &[HitRegion], point: (f32, f32)) -> Option<&str> {
    regions
        .iter()
        .rev()
        .find(|region| region.rect.contains(point.0, point.1))
        .map(|region| region.id.as_str())
}

#[derive(Default)]
pub struct Press {
    down: bool,
    held: bool,
}

/// Where a press that began on this sample landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Began {
    OnEdge,
    Outside,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PressSample {
    /// The button is down and the press began on the edge.
    pub held: bool,
    pub began: Option<Began>,
}

impl Press {
    pub fn sample(&mut self, down: bool, inside: bool) -> PressSample {
        let began = down && !self.down;
        if began {
            self.held = inside;
        }
        if !down {
            self.held = false;
        }
        self.down = down;
        PressSample {
            held: self.held,
            began: began.then_some(if inside {
                Began::OnEdge
            } else {
                Began::Outside
            }),
        }
    }
}

/// Whether `point` lies on the toolbar itself (its frame or a session dot),
/// where a press may start dragging it.
pub fn on_toolbar(regions: &[HitRegion], point: (f32, f32)) -> bool {
    regions.iter().any(|region| {
        (region.id == "toolbar" || region.id.starts_with("tile:"))
            && region.rect.contains(point.0, point.1)
    })
}

/// Pointer travel, in points, that turns a press on the toolbar into a drag.
const DRAG_THRESHOLD: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DragStep {
    Idle,
    /// The toolbar follows the pointer to this unclamped offset.
    Move(f32),
    /// The drag ended; the toolbar settles on the nearer half of the screen.
    Drop,
}

#[derive(Clone, Copy)]
struct DragPress {
    start: (f32, f32),
    edge_y: f32,
    dragging: bool,
}

/// Dragging the toolbar along its edge. A press on the toolbar that travels
/// less than [`DRAG_THRESHOLD`] stays a click; past it the toolbar follows
/// the pointer vertically until release. Cursor positions are global with y
/// growing upward.
#[derive(Default)]
pub struct ToolbarDrag {
    down: bool,
    press: Option<DragPress>,
}

impl ToolbarDrag {
    pub fn dragging(&self) -> bool {
        self.press.is_some_and(|press| press.dragging)
    }
    pub fn sample(
        &mut self,
        down: bool,
        cursor: (f32, f32),
        on_toolbar: bool,
        edge_y: f32,
    ) -> DragStep {
        let began = down && !self.down;
        self.down = down;
        if !down {
            return match self.press.take() {
                Some(press) if press.dragging => DragStep::Drop,
                _ => DragStep::Idle,
            };
        }
        if began && on_toolbar {
            self.press = Some(DragPress {
                start: cursor,
                edge_y,
                dragging: false,
            });
            return DragStep::Idle;
        }
        let Some(press) = self.press.as_mut() else {
            return DragStep::Idle;
        };
        let (dx, dy) = (cursor.0 - press.start.0, cursor.1 - press.start.1);
        if !press.dragging && dx.hypot(dy) < DRAG_THRESHOLD {
            return DragStep::Idle;
        }
        press.dragging = true;
        DragStep::Move(press.edge_y - dy)
    }
}

/// One permission-free sample of global input: the pointer in screen
/// points, the modifier state, the primary button and Escape.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub cursor: (f32, f32),
    pub keys: super::option_tap::KeyState,
    pub button: bool,
    pub escape: bool,
}

/// A press can reach both the global sampler and the window during a
/// change of activation. Only the first delivery may dismiss a layer.
#[derive(Default)]
pub struct EscapePress {
    last_escape: bool,
    handled: bool,
}

impl EscapePress {
    pub fn sample(&mut self, down: bool, eligible: bool) -> bool {
        let was_escape = std::mem::replace(&mut self.last_escape, down);
        if was_escape && !down {
            self.handled = false;
        }
        !was_escape && down && eligible && self.key_down()
    }

    pub fn key_down(&mut self) -> bool {
        !std::mem::replace(&mut self.handled, true)
    }

    pub fn key_up(&mut self) {
        if !self.last_escape {
            self.handled = false;
        }
    }
}

/// Where the edge window sits in the window stack. At rest it floats over
/// ordinary windows; while the person uses it, it rises above other apps'
/// always-on-top windows so nothing covers the surface under their hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Resting,
    Engaged,
}

impl Layer {
    /// `touched`: the edge holds the pointer (hover, press or drag).
    /// `open`: a panel is expanded or press-to-talk is listening.
    pub fn of(shown: bool, touched: bool, open: bool) -> Self {
        if shown && (touched || open) {
            Self::Engaged
        } else {
            Self::Resting
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AttentionKind {
    Question,
    Failed,
    Complete,
}

#[derive(Default)]
pub struct Attention {
    edge: HashSet<(String, AttentionKind)>,
    notified: HashSet<(String, AttentionKind)>,
}

impl Attention {
    pub fn decide(
        &mut self,
        id: &str,
        kind: AttentionKind,
        session_source: bool,
        live: bool,
        edge_shows: bool,
    ) -> (bool, bool) {
        let key = (id.into(), kind);
        let both = kind == AttentionKind::Complete;
        let on_edge = self.edge.contains(&key);
        let notified = !both && self.notified.contains(&key);
        let edge = edge_shows && live && !on_edge && !notified;
        let notification =
            session_source && !self.notified.contains(&key) && (both || !(edge || on_edge));
        if edge {
            self.edge.insert(key.clone());
        }
        if notification {
            self.notified.insert(key);
        }
        (edge, notification)
    }
    pub fn end(&mut self, id: &str, kind: AttentionKind) {
        let key = (id.into(), kind);
        self.edge.remove(&key);
        self.notified.remove(&key);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub task: String,
    pub kind: AttentionKind,
    pub at: u64,
}

/// The DOM retains a leaving notice for 90ms before the next one is mounted.
#[derive(Default)]
pub struct NoticePresence {
    pub drawn: Option<Notice>,
    pub entered: u64,
    pub leaving: Option<u64>,
}

impl NoticePresence {
    pub fn update(&mut self, wanted: Option<Notice>, now: u64) {
        let same = self.drawn.as_ref().map(|n| (&n.task, n.kind))
            == wanted.as_ref().map(|n| (&n.task, n.kind));
        if same {
            self.drawn = wanted;
            self.leaving = None;
        } else if self.drawn.is_none()
            || self.leaving.is_some_and(|at| now.saturating_sub(at) >= 90)
        {
            self.drawn = wanted;
            self.entered = now;
            self.leaving = None;
        } else if self.leaving.is_none() {
            self.leaving = Some(now);
        }
    }
}

#[cfg(test)]
mod notice_presence_tests {
    use super::*;
    #[test]
    fn replacement_waits_for_the_retained_exit_and_reentry_cancels_exit() {
        let first = Notice {
            task: "first".into(),
            kind: AttentionKind::Question,
            at: 0,
        };
        let second = Notice {
            task: "second".into(),
            ..first.clone()
        };
        let mut presence = NoticePresence::default();
        presence.update(Some(first.clone()), 0);
        presence.update(Some(second.clone()), 100);
        presence.update(Some(second.clone()), 189);
        assert_eq!(presence.drawn, Some(first.clone()));
        presence.update(Some(second.clone()), 190);
        assert_eq!(presence.drawn, Some(second.clone()));
        presence.update(None, 200);
        presence.update(Some(second.clone()), 250);
        assert_eq!(presence.drawn, Some(second));
        assert_eq!(presence.leaving, None);
    }
}

#[derive(Default)]
pub struct Notices {
    pub shown: Option<Notice>,
    pub until: Option<u64>,
    pub waiting: VecDeque<Notice>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NoticeState {
    Ready,
    Arriving,
    Over,
}

pub fn notice_state(dot: Option<&Dot>, kind: AttentionKind) -> NoticeState {
    match dot {
        None => NoticeState::Arriving,
        Some(dot) if kind == AttentionKind::Question && dot.awaiting_input => NoticeState::Ready,
        Some(dot)
            if kind == AttentionKind::Failed
                && dot.status == Status::Waiting
                && !dot.awaiting_input =>
        {
            NoticeState::Ready
        }
        _ => NoticeState::Over,
    }
}

impl Notices {
    pub fn enqueue(&mut self, notice: Notice) {
        if self
            .shown
            .iter()
            .chain(&self.waiting)
            .any(|old| old.task == notice.task && old.kind == notice.kind)
        {
            return;
        }
        self.waiting.push_back(notice);
    }
    pub fn advance(&mut self, now: u64, state: impl Fn(&Notice) -> NoticeState) {
        if let Some(shown) = &self.shown {
            if self.until.is_some_and(|until| now >= until) || state(shown) == NoticeState::Over {
                self.shown = None;
                self.until = None;
            }
            return;
        }
        self.waiting.retain(|notice| match state(notice) {
            NoticeState::Ready => true,
            NoticeState::Over => false,
            NoticeState::Arriving => now.saturating_sub(notice.at) < 2000,
        });
        if self
            .waiting
            .front()
            .is_some_and(|notice| state(notice) == NoticeState::Ready)
        {
            self.shown = self.waiting.pop_front();
            self.until = Some(now + 4000);
        }
    }
    /// A notice waits to show, or the shown one times out.
    pub fn pending(&self) -> bool {
        self.until.is_some() || !self.waiting.is_empty()
    }
    pub fn hold(&mut self, held: bool, now: u64) {
        if self.shown.is_some() && self.until.is_none() != held {
            self.until = (!held).then_some(now + 4000);
        }
    }
}

pub fn bar_heights(recent: &[f32]) -> [f32; 4] {
    std::array::from_fn(|index| {
        let at = recent.len() as isize - 4 + index as isize;
        let level = usize::try_from(at)
            .ok()
            .and_then(|at| recent.get(at))
            .copied()
            .unwrap_or(0.0)
            .clamp(0.0, 1.0);
        (30.0 + ([9.0, 13.0, 13.0, 12.0][index] - 3.0) * level * 10.0).round() / 10.0
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_is_consumed_once_across_window_activation_changes() {
        let mut press = EscapePress::default();
        assert!(press.key_down());
        assert!(!press.sample(true, true));
        press.key_up();
        assert!(!press.sample(true, true));
        assert!(!press.sample(false, true));

        assert!(press.sample(true, true));
        assert!(!press.key_down());
        assert!(!press.sample(false, false));
        assert!(!press.sample(true, false));
        assert!(!press.sample(true, true));
        assert!(!press.sample(false, true));
        assert!(press.sample(true, true));
    }

    #[test]
    fn every_settings_page_opens_from_its_own_hit_target() {
        for page in SettingsPage::ALL {
            assert_eq!(
                SettingsPage::from_hit(&format!("settings:{}", page.key())),
                Some(page)
            );
        }
        assert_eq!(SettingsPage::from_hit("settings:unknown"), None);
        assert_eq!(SettingsPage::from_hit("voice-model"), None);
    }

    #[test]
    fn layer_rises_only_while_the_shown_edge_is_in_use() {
        assert_eq!(Layer::of(true, false, false), Layer::Resting);
        assert_eq!(Layer::of(true, true, false), Layer::Engaged);
        assert_eq!(Layer::of(true, false, true), Layer::Engaged);
        assert_eq!(Layer::of(false, true, true), Layer::Resting);
    }
    fn dot(id: impl ToString, status: Status, at: i64) -> Dot {
        Dot {
            id: id.to_string(),
            status,
            awaiting_input: status == Status::Waiting,
            updated: at,
            viewed: None,
        }
    }

    #[test]
    fn foreground_summon_cycles_independently_of_the_closed_unread_pager() {
        let ids = vec!["a".into(), "b".into(), "c".into()];
        assert_eq!(next_needs_user(&ids, None), Some("a"));
        assert_eq!(next_needs_user(&ids, Some("a")), Some("b"));
        assert_eq!(next_needs_user(&ids, Some("c")), Some("a"));
        assert_eq!(next_needs_user(&ids, Some("deleted")), Some("a"));
        assert_eq!(next_needs_user(&[], Some("a")), None);
    }

    #[test]
    fn answered_question_leaves_even_when_followed_by_an_unread_failure() {
        let mut session = dot("a", Status::Waiting, 1);
        assert!(notice_state(Some(&session), AttentionKind::Question) == NoticeState::Ready);
        session.awaiting_input = false;
        assert!(notice_state(Some(&session), AttentionKind::Question) == NoticeState::Over);
        assert!(notice_state(Some(&session), AttentionKind::Failed) == NoticeState::Ready);
    }
    fn eight(status: Status) -> Vec<Dot> {
        (0..8).map(|i| dot(i, status, i)).collect()
    }
    fn ids(dots: &[Dot]) -> Vec<String> {
        dots.iter().map(|dot| dot.id.clone()).collect()
    }
    fn edge(dots: &[Dot]) -> Slots {
        Slots {
            slots: ids(dots),
            line: BTreeMap::new(),
        }
    }

    #[test]
    fn reading_never_moves_tiles_or_invites_waiting_overflow() {
        let mut dots = eight(Status::Done);
        dots.push(dot("overflow", Status::Running, 9));
        let first = Slots::next(Some(&edge(&dots[..8])), &dots, false, &ids(&dots));
        dots[0].status = Status::Idle;
        let next = Slots::next(Some(&first), &dots, false, &ids(&dots));
        assert_eq!(next.slots, first.slots);
    }
    #[test]
    fn a_new_question_replaces_a_result_in_place_and_freezes_under_pointer() {
        let mut dots = eight(Status::Done);
        let before = edge(&dots);
        dots.push(dot("question", Status::Waiting, 10));
        assert_eq!(
            Slots::next(Some(&before), &dots, true, &ids(&dots)).slots,
            before.slots
        );
        let next = Slots::next(Some(&before), &dots, false, &ids(&dots));
        assert_eq!(next.slots[0], "question");
        assert_eq!(&next.slots[1..], &before.slots[1..]);
    }
    #[test]
    fn reading_uses_view_watermark_when_a_new_session_arrives() {
        let mut dots = eight(Status::Idle);
        for (i, dot) in dots.iter_mut().enumerate() {
            dot.viewed = Some(20 - i as i64);
        }
        let before = edge(&dots);
        dots.push(dot("new", Status::Running, 21));
        assert_eq!(
            Slots::next(Some(&before), &dots, false, &ids(&dots)).slots[7],
            "new"
        );
    }
    #[test]
    fn archived_members_leave_even_when_frozen_and_waiters_fill_free_slots() {
        let dots = eight(Status::Running);
        let before = edge(&dots);
        let mut next_dots = dots[1..].to_vec();
        next_dots.push(dot("new", Status::Waiting, 10));
        let frozen = Slots::next(Some(&before), &next_dots, true, &ids(&next_dots));
        assert_eq!(frozen.slots.len(), 7);
        assert_eq!(
            Slots::next(Some(&frozen), &next_dots, false, &ids(&next_dots)).slots[7],
            "new"
        );
    }
    #[test]
    fn storage_is_database_scoped_and_tolerates_unknown_line_values() {
        let saved = Slots::parse(
            &serde_json::json!({"slots":["a","a","b"],"line":{"q":"waiting","future":"unknown"}}),
        )
        .unwrap();
        assert_eq!(saved.slots, ["a", "b"]);
        assert_eq!(saved.line.len(), 1);
        assert_ne!(slots_key("first"), slots_key("second"));
        assert!(Slots::parse(&serde_json::json!({"slots":[42]})).is_none());
    }
    #[test]
    fn target_is_captured_from_open_card_never_a_hover_preview() {
        assert_eq!(
            Panel::Session("a".into()).target(None),
            Target::Session("a".into())
        );
        assert_eq!(
            Panel::Peek("a".into()).target(None),
            Target::NewSession(None)
        );
        assert_eq!(
            Panel::NewSession(Some("p".into())).target(None),
            Target::NewSession(Some("p".into()))
        );
        assert_eq!(Panel::Unread.target(Some("b")), Target::Session("b".into()));
    }
    #[test]
    fn voice_revises_partial_and_final_wins_and_early_release_sends_nothing() {
        let mut talk = Talk::default();
        talk.begin(Target::NewSession(None));
        assert!(talk.end("late").is_none());
        talk.started();
        assert_eq!(talk, Talk::Idle);
        talk.begin(Target::Session("a".into()));
        talk.started();
        talk.hear("first".into());
        talk.hear("revised".into());
        assert_eq!(
            talk.end("  final  "),
            Some((Target::Session("a".into()), "final".into()))
        );
        assert_eq!(talk, Talk::Idle);
    }
    #[test]
    fn region_is_normalized_and_clicks_cancel() {
        assert_eq!(
            Rect::between((20.0, 30.0), (10.0, 5.0)),
            Rect {
                x: 10.0,
                y: 5.0,
                width: 10.0,
                height: 25.0
            }
        );
        assert!(!Rect::between((0.0, 0.0), (8.0, 7.0)).valid_pick());
        assert!(Rect::between((0.0, 0.0), (8.0, 8.0)).valid_pick());
    }
    #[test]
    fn dragging_retains_pointer_and_each_press_is_reported_once() {
        let sample = |held, began| PressSample { held, began };
        let mut press = Press::default();
        assert_eq!(press.sample(true, true), sample(true, Some(Began::OnEdge)));
        assert_eq!(press.sample(true, false), sample(true, None));
        assert_eq!(press.sample(false, false), sample(false, None));
        assert_eq!(
            press.sample(true, false),
            sample(false, Some(Began::Outside))
        );
        assert_eq!(press.sample(true, false), sample(false, None));
    }
    #[test]
    fn a_press_on_the_toolbar_drags_it_once_it_travels_five_points() {
        let mut drag = ToolbarDrag::default();
        assert_eq!(
            drag.sample(true, (100.0, 500.0), true, 20.0),
            DragStep::Idle
        );
        assert_eq!(
            drag.sample(true, (102.0, 497.0), false, 20.0),
            DragStep::Idle
        );
        assert!(!drag.dragging());
        // Global y grows upward, so moving the pointer down lowers the edge.
        assert_eq!(
            drag.sample(true, (100.0, 440.0), false, 20.0),
            DragStep::Move(80.0)
        );
        assert!(drag.dragging());
        assert_eq!(
            drag.sample(true, (900.0, 560.0), false, 80.0),
            DragStep::Move(-40.0)
        );
        assert_eq!(
            drag.sample(false, (900.0, 560.0), false, -40.0),
            DragStep::Drop
        );
        assert!(!drag.dragging());
    }
    #[test]
    fn a_short_press_is_a_click_and_presses_elsewhere_never_drag() {
        let mut drag = ToolbarDrag::default();
        drag.sample(true, (0.0, 0.0), true, 0.0);
        assert_eq!(drag.sample(true, (3.0, 3.0), true, 0.0), DragStep::Idle);
        assert_eq!(drag.sample(false, (3.0, 3.0), true, 0.0), DragStep::Idle);
        // A press that began off the toolbar never drags, even when the held
        // pointer later crosses it.
        drag.sample(true, (0.0, 0.0), false, 0.0);
        assert_eq!(drag.sample(true, (0.0, 50.0), true, 0.0), DragStep::Idle);
        assert_eq!(drag.sample(false, (0.0, 50.0), true, 0.0), DragStep::Idle);
    }
    #[test]
    fn the_toolbar_is_its_frame_and_its_dots() {
        let region = |id: &str, x: f32| HitRegion {
            rect: Rect {
                x,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            },
            id: id.into(),
        };
        let regions = [
            region("toolbar", 0.0),
            region("tile:a", 20.0),
            region("panel", 40.0),
        ];
        assert!(on_toolbar(&regions, (5.0, 5.0)));
        assert!(on_toolbar(&regions, (25.0, 5.0)));
        assert!(!on_toolbar(&regions, (45.0, 5.0)));
    }
    #[test]
    fn notices_are_fifo_deduplicated_and_pause_while_hovered() {
        let mut queue = Notices::default();
        let notice = Notice {
            task: "a".into(),
            kind: AttentionKind::Question,
            at: 0,
        };
        queue.enqueue(notice.clone());
        queue.enqueue(notice);
        queue.enqueue(Notice {
            task: "b".into(),
            kind: AttentionKind::Failed,
            at: 0,
        });
        queue.advance(0, |_| NoticeState::Ready);
        assert_eq!(queue.waiting.len(), 1);
        queue.hold(true, 3900);
        queue.advance(60000, |_| NoticeState::Ready);
        assert_eq!(queue.shown.as_ref().unwrap().task, "a");
        queue.hold(false, 60000);
        queue.advance(64000, |_| NoticeState::Ready);
        assert!(queue.shown.is_none());
        queue.advance(64001, |_| NoticeState::Ready);
        assert_eq!(queue.shown.as_ref().unwrap().task, "b");
    }
    #[test]
    fn arriving_notice_times_out_without_blocking_next() {
        let mut queue = Notices::default();
        for task in ["a", "b"] {
            queue.enqueue(Notice {
                task: task.into(),
                kind: AttentionKind::Question,
                at: 0,
            });
        }
        let state = |notice: &Notice| {
            if notice.task == "a" {
                NoticeState::Arriving
            } else {
                NoticeState::Ready
            }
        };
        queue.advance(100, state);
        assert!(queue.shown.is_none());
        queue.advance(2000, state);
        assert_eq!(queue.shown.as_ref().unwrap().task, "b");
    }
    #[test]
    fn question_has_one_owner_and_completion_reaches_both_and_reconnect_is_silent() {
        let mut router = Attention::default();
        assert_eq!(
            router.decide("a", AttentionKind::Question, false, true, true),
            (true, false)
        );
        assert_eq!(
            router.decide("a", AttentionKind::Question, true, true, true),
            (false, false)
        );
        router.end("a", AttentionKind::Question);
        assert_eq!(
            router.decide("a", AttentionKind::Question, true, true, false),
            (false, true)
        );
        assert_eq!(
            router.decide("a", AttentionKind::Question, false, true, true),
            (false, false)
        );
        assert_eq!(
            router.decide("a", AttentionKind::Complete, true, true, true),
            (true, true)
        );
        assert_eq!(
            router.decide("b", AttentionKind::Failed, false, false, true),
            (false, false)
        );
    }
    #[test]
    fn level_meter_uses_latest_four_and_clamps() {
        assert_eq!(bar_heights(&[]), [3.0; 4]);
        assert_eq!(
            bar_heights(&[9.0, -1.0, 0.5, 1.0, 2.0]),
            [3.0, 8.0, 13.0, 12.0]
        );
    }
}

#[cfg(test)]
mod panel_presence_tests {
    use super::*;
    #[test]
    fn independent_frames_retain_content_until_their_authored_exit_ends() {
        let mut p = PanelPresence::default();
        p.update(&Panel::Session("first".into()), 0);
        let changed = p.update(&Panel::Session("second".into()), 10);
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0].shown, Panel::Session("second".into()));
        let layers = p.update(&Panel::Settings, 20);
        assert_eq!(layers.len(), 2);
        assert!(
            layers
                .iter()
                .find(|l| l.slot == "settings-menu")
                .unwrap()
                .on
        );
        assert!(!layers.iter().find(|l| l.slot == "card").unwrap().on);
        assert_eq!(p.update(&Panel::Closed, 100).len(), 2);
        assert_eq!(p.update(&Panel::Closed, 259).len(), 2);
        assert_eq!(p.update(&Panel::Closed, 260).len(), 1);
        assert!(p.update(&Panel::Closed, 340).is_empty());
    }
    #[test]
    fn reopening_during_exit_cancels_retirement() {
        let mut p = PanelPresence::default();
        p.update(&Panel::Settings, 0);
        p.update(&Panel::Closed, 10);
        assert!(p.update(&Panel::Settings, 100)[0].on);
        assert!(p.update(&Panel::Settings, 500)[0].on);
    }
}

/// Edge timers: a hover panel closes shortly after the pointer leaves it;
/// the expanded toolbar stays out longer so its icons remain reachable, and
/// it does not fold while the pointer rests on it.
#[derive(Default)]
pub struct Delays {
    hover_left: Option<u64>,
    collapse_at: Option<u64>,
}
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DelayActions {
    pub close_hover: bool,
    pub collapse: bool,
}
impl Delays {
    pub fn leave_hover(&mut self, now: u64) {
        self.hover_left.get_or_insert(now);
    }
    pub fn keep_hover(&mut self) {
        self.hover_left = None;
    }
    pub fn schedule_collapse(&mut self, now: u64) {
        self.collapse_at = Some(now + IDLE_COLLAPSE_MS);
    }
    /// The pointer is on the toolbar: a pending collapse restarts its full
    /// wait, so the toolbar folds only once the pointer has been away.
    pub fn hold_collapse(&mut self, now: u64) {
        if self.collapse_at.is_some() {
            self.schedule_collapse(now);
        }
    }
    pub fn cancel_collapse(&mut self) {
        self.collapse_at = None;
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    /// A hover close or a collapse is due later.
    pub fn armed(&self) -> bool {
        self.hover_left.is_some() || self.collapse_at.is_some()
    }
    pub fn poll(&mut self, now: u64, transient: bool, can_collapse: bool) -> DelayActions {
        let mut action = DelayActions::default();
        if self
            .hover_left
            .is_some_and(|at| now.saturating_sub(at) >= HOVER_CLOSE_MS)
        {
            self.hover_left = None;
            action.close_hover = transient;
            self.schedule_collapse(now);
        }
        if self.collapse_at.is_some_and(|at| now >= at) {
            self.collapse_at = None;
            action.collapse = can_collapse;
        }
        action
    }
}
pub fn keeps_hover(panel: &Panel, id: Option<&str>) -> bool {
    let Some(id) = id else { return false };
    match panel {
        Panel::Peek(_) => {
            matches!(id, "panel" | "preview" | "panel-slot:peek")
                || id.starts_with("tile:")
                || id.starts_with("turn:")
        }
        Panel::List { .. } => {
            matches!(
                id,
                "panel" | "preview" | "all" | "customize" | "panel-slot:list"
            ) || id.starts_with("row:")
                || id.starts_with("turn:")
                || id.starts_with("control:customize/")
        }
        _ => false,
    }
}
/// Whether a press on `id` lands on a hover-born panel's own surface. The
/// toolbar control that opened it (a session tile, the list button) is left
/// out: its click has its own meaning.
pub fn on_transient_surface(panel: &Panel, id: &str) -> bool {
    panel.transient() && keeps_hover(panel, Some(id)) && id != "all" && !id.starts_with("tile:")
}
#[cfg(test)]
mod delay_tests {
    use super::*;
    #[test]
    fn lifecycle_constants_are_pinned_to_original_hooks_and_state() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-lifecycle.json"
        ))
        .unwrap();
        assert_eq!(reference["timers_ms"]["hover_close"], HOVER_CLOSE_MS);
        assert_eq!(reference["timers_ms"]["sent_feedback"], SENT_SHOWN_MS);
        assert_eq!(
            reference["timers_ms"]["notice_feedback"],
            TALK_NOTICE_SHOWN_MS
        );
    }
    #[test]
    fn hover_exit_closes_the_panel_then_the_toolbar_folds_after_the_idle_wait() {
        let mut d = Delays::default();
        d.leave_hover(100);
        assert_eq!(
            d.poll(99 + HOVER_CLOSE_MS, true, false),
            DelayActions::default()
        );
        let closed = 100 + HOVER_CLOSE_MS;
        assert_eq!(
            d.poll(closed, true, false),
            DelayActions {
                close_hover: true,
                collapse: false
            }
        );
        assert_eq!(
            d.poll(closed + IDLE_COLLAPSE_MS - 1, false, true),
            DelayActions::default()
        );
        assert_eq!(
            d.poll(closed + IDLE_COLLAPSE_MS, false, true),
            DelayActions {
                close_hover: false,
                collapse: true
            }
        );
    }
    #[test]
    fn resting_on_the_toolbar_holds_the_collapse_until_the_pointer_leaves() {
        let mut d = Delays::default();
        d.schedule_collapse(0);
        for now in (0..=3 * IDLE_COLLAPSE_MS).step_by(100) {
            d.hold_collapse(now);
            assert_eq!(d.poll(now, false, true), DelayActions::default());
        }
        let left = 3 * IDLE_COLLAPSE_MS;
        assert_eq!(
            d.poll(left + IDLE_COLLAPSE_MS - 1, false, true),
            DelayActions::default()
        );
        assert!(d.poll(left + IDLE_COLLAPSE_MS, false, true).collapse);
    }
    #[test]
    fn holding_without_a_pending_collapse_schedules_nothing() {
        let mut d = Delays::default();
        d.hold_collapse(0);
        assert_eq!(
            d.poll(10 * IDLE_COLLAPSE_MS, false, true),
            DelayActions::default()
        );
    }
    #[test]
    fn reentering_cancels_hover_exit_and_opening_cancels_collapse() {
        let mut d = Delays::default();
        d.leave_hover(0);
        d.keep_hover();
        assert_eq!(d.poll(HOVER_CLOSE_MS, true, false), DelayActions::default());
        d.schedule_collapse(HOVER_CLOSE_MS);
        d.cancel_collapse();
        assert_eq!(
            d.poll(HOVER_CLOSE_MS + IDLE_COLLAPSE_MS, false, true),
            DelayActions::default()
        );
    }
    #[test]
    fn repeated_close_restarts_the_delay_and_guarded_timeout_is_consumed() {
        let mut d = Delays::default();
        d.schedule_collapse(0);
        d.schedule_collapse(100);
        assert_eq!(
            d.poll(IDLE_COLLAPSE_MS, false, true),
            DelayActions::default()
        );
        assert_eq!(
            d.poll(100 + IDLE_COLLAPSE_MS, false, false),
            DelayActions::default()
        );
        assert_eq!(
            d.poll(200 + IDLE_COLLAPSE_MS, false, true),
            DelayActions::default()
        );
    }
    #[test]
    fn receipt_and_notice_expire_at_original_feedback_deadlines() {
        let receipt = Talk::Sent {
            text: "message".into(),
            title: "session".into(),
            until: SENT_SHOWN_MS,
        };
        assert!(!receipt.feedback_expired(2199, None));
        assert!(receipt.feedback_expired(2200, None));
        let notice = Talk::Notice("reason".into());
        assert!(!notice.feedback_expired(7999, Some(TALK_NOTICE_SHOWN_MS)));
        assert!(notice.feedback_expired(8000, Some(TALK_NOTICE_SHOWN_MS)));
    }
    #[test]
    fn hover_regions_follow_the_kind_of_panel() {
        let peek = Panel::Peek("task".into());
        let list = Panel::List { held: false };
        assert!(keeps_hover(&peek, Some("tile:task")));
        assert!(keeps_hover(&peek, Some("panel-slot:peek")));
        assert!(keeps_hover(&list, Some("panel-slot:list")));
        assert!(!keeps_hover(&list, Some("tile:task")));
        assert!(!keeps_hover(&peek, Some("all")));
        assert!(keeps_hover(&list, Some("control:customize/1")));
    }
}

/// A hover panel closes this long after the pointer leaves it.
pub const HOVER_CLOSE_MS: u64 = 600;
/// The expanded toolbar folds this long after it was last used.
pub const IDLE_COLLAPSE_MS: u64 = 3000;
// The reference folded the toolbar 600 ms after its panel closed, too soon
// to reach for another icon; the edge waits several times longer on purpose.
const _: () = assert!(IDLE_COLLAPSE_MS >= 5 * HOVER_CLOSE_MS);
pub const SENT_SHOWN_MS: u64 = 2200;
pub const TALK_NOTICE_SHOWN_MS: u64 = 8000;
