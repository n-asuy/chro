//! Session-list preferences (sidebar and inbox) stored in the backend UI-state
//! document.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, OnceLock};

use serde_json::{Map, Value};

pub const PIN_STORAGE_KEY: &str = "workspace-layout:pinned-sessions:v1";
pub const SORT_STORAGE_KEY: &str = "workspace-layout:projects-sort-mode:v1";
pub const COLLAPSED_SECTIONS_STORAGE_KEY: &str = "workspace-layout:projects-collapsed-sections:v1";
pub const NEST_DELEGATIONS_STORAGE_KEY: &str = "workspace-layout:nest-delegations:v1";
pub const INBOX_RESULTS_STORAGE_KEY: &str = "workspace-layout:inbox-results:v1";

pub type PinMap = BTreeMap<String, String>;

/// A fixed top-level band of the left dock, each independently collapsible.
///
/// Which bands exist depends on the grouping mode: the Pinned / Projects /
/// Chats trio, or the single Sessions band the other modes fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SidebarSection {
    Pinned,
    Projects,
    Chats,
    Sessions,
}

pub type CollapsedSections = BTreeSet<SidebarSection>;

impl SidebarSection {
    pub const fn storage_value(self) -> &'static str {
        match self {
            Self::Pinned => "pinned",
            Self::Projects => "projects",
            Self::Chats => "chats",
            Self::Sessions => "sessions",
        }
    }

    pub fn from_storage_value(value: &str) -> Option<Self> {
        Some(match value {
            "pinned" => Self::Pinned,
            "projects" => Self::Projects,
            "chats" => Self::Chats,
            "sessions" => Self::Sessions,
            _ => return None,
        })
    }
}

/// The bands the user has folded away. Unlike per-project collapse (which is
/// session-scoped browsing state), this is a layout preference and survives
/// restarts: someone who works out of Pinned can fold Projects and Chats away
/// for good.
///
/// Anything unreadable — a band renamed or dropped by a later version — voids
/// the whole value, so a stale entry leaves everything expanded rather than
/// silently hiding a band the user can no longer name.
pub fn read_collapsed_sections(ui_state: &Map<String, Value>) -> CollapsedSections {
    ui_state
        .get(COLLAPSED_SECTIONS_STORAGE_KEY)
        .and_then(Value::as_array)
        .and_then(|entries| {
            entries
                .iter()
                .map(|entry| entry.as_str().and_then(SidebarSection::from_storage_value))
                .collect::<Option<CollapsedSections>>()
        })
        .unwrap_or_default()
}

/// Folds `section` away, or unfolds it. Every other band is left alone, so the
/// bands collapse independently.
pub fn toggle_collapsed_section(collapsed: &mut CollapsedSections, section: SidebarSection) {
    if !collapsed.remove(&section) {
        collapsed.insert(section);
    }
}

/// The bands folded away right now: the user's choice once they have made one
/// this session, otherwise the persisted snapshot. Without the gate a UI-state
/// response already in flight when the user collapsed a band unfolds it again a
/// moment later.
pub fn collapsed_sections(ui_state: &Map<String, Value>) -> CollapsedSections {
    SharedChoice::current(&SHARED_COLLAPSED_SECTIONS)
        .unwrap_or_else(|| read_collapsed_sections(ui_state))
}

/// Folds `section` away, or unfolds it, and returns the full set to persist.
pub fn toggle_collapsed_section_shared(
    ui_state: &Map<String, Value>,
    section: SidebarSection,
) -> CollapsedSections {
    SharedChoice::update(
        &SHARED_COLLAPSED_SECTIONS,
        || read_collapsed_sections(ui_state),
        |collapsed| toggle_collapsed_section(collapsed, section),
    )
}

pub fn collapsed_sections_value(collapsed: &CollapsedSections) -> Value {
    Value::Array(
        collapsed
            .iter()
            .map(|section| Value::String(section.storage_value().into()))
            .collect(),
    )
}

/// A sidebar preference whose authoritative value lives in this process.
///
/// Every window derives its view of a preference from its own backend snapshot
/// of the UI-state document, and that snapshot lags: another window's write, or
/// simply a UI-state response already in flight when the user clicked, rolls
/// the local copy back. Seeding once here and mutating in place means a toggle
/// composes against the user's last choice instead of against whichever
/// snapshot happened to be current.
#[derive(Default)]
struct SharedChoice<T> {
    chosen: bool,
    value: T,
}

impl<T: Clone + Default> SharedChoice<T> {
    /// The user's choice this session, or `None` until they have made one.
    fn current(cell: &OnceLock<Mutex<Self>>) -> Option<T> {
        let shared = cell.get()?.lock().expect("shared sidebar preference");
        shared.chosen.then(|| shared.value.clone())
    }

    fn update(
        cell: &OnceLock<Mutex<Self>>,
        seed: impl FnOnce() -> T,
        mutate: impl FnOnce(&mut T),
    ) -> T {
        let shared = cell.get_or_init(|| Mutex::new(Self::default()));
        let mut shared = shared.lock().expect("shared sidebar preference");
        if !shared.chosen {
            shared.value = seed();
            shared.chosen = true;
        }
        mutate(&mut shared.value);
        shared.value.clone()
    }
}

static SHARED_PINS: OnceLock<Mutex<SharedChoice<PinMap>>> = OnceLock::new();
static SHARED_NEST_DELEGATIONS: OnceLock<Mutex<SharedChoice<bool>>> = OnceLock::new();
static SHARED_INBOX_RESULTS: OnceLock<Mutex<SharedChoice<bool>>> = OnceLock::new();
static SHARED_COLLAPSED_SECTIONS: OnceLock<Mutex<SharedChoice<CollapsedSections>>> =
    OnceLock::new();

/// Whether delegated sessions sit under the session that delegated them. On
/// unless the persisted value says otherwise; anything but a boolean is ignored.
pub fn read_nest_delegations(ui_state: &Map<String, Value>) -> bool {
    ui_state
        .get(NEST_DELEGATIONS_STORAGE_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(true)
}

/// The user's choice once they have made one this session, otherwise the
/// persisted snapshot.
pub fn nest_delegations(ui_state: &Map<String, Value>) -> bool {
    SharedChoice::current(&SHARED_NEST_DELEGATIONS)
        .unwrap_or_else(|| read_nest_delegations(ui_state))
}

/// Flips the choice and returns the value to persist.
pub fn toggle_nest_delegations_shared(ui_state: &Map<String, Value>) -> bool {
    SharedChoice::update(
        &SHARED_NEST_DELEGATIONS,
        || read_nest_delegations(ui_state),
        |nest| *nest = !*nest,
    )
}

/// Whether unread results join the inbox beside the sessions awaiting a
/// decision. Off unless the persisted value says otherwise; anything but a
/// boolean is ignored.
pub fn read_inbox_results(ui_state: &Map<String, Value>) -> bool {
    ui_state
        .get(INBOX_RESULTS_STORAGE_KEY)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The inbox scope: the user's choice once they have made one this session,
/// otherwise the persisted snapshot.
pub fn inbox_scope(ui_state: &Map<String, Value>) -> crate::inbox::InboxScope {
    let results = SharedChoice::current(&SHARED_INBOX_RESULTS)
        .unwrap_or_else(|| read_inbox_results(ui_state));
    if results {
        crate::inbox::InboxScope::DecisionsAndResults
    } else {
        crate::inbox::InboxScope::Decisions
    }
}

/// Flips the choice and returns the value to persist.
pub fn toggle_inbox_results_shared(ui_state: &Map<String, Value>) -> bool {
    SharedChoice::update(
        &SHARED_INBOX_RESULTS,
        || read_inbox_results(ui_state),
        |results| *results = !*results,
    )
}

pub fn read_pins(ui_state: &Map<String, Value>) -> PinMap {
    ui_state
        .get(PIN_STORAGE_KEY)
        .and_then(Value::as_object)
        .map(|pins| {
            pins.iter()
                .filter_map(|(id, at)| Some((id.clone(), at.as_str()?.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
pub fn toggle_pin(ui_state: &Map<String, Value>, task_id: &str, at: &str) -> PinMap {
    let mut pins = read_pins(ui_state);
    toggle_pin_in(&mut pins, task_id, at);
    pins
}

/// Serializes pin mutations from every window in this process, so a lagging
/// snapshot cannot silently drop another window's latest pin.
pub fn toggle_pin_shared(ui_state: &Map<String, Value>, task_id: &str, at: &str) -> PinMap {
    SharedChoice::update(
        &SHARED_PINS,
        || read_pins(ui_state),
        |pins| toggle_pin_in(pins, task_id, at),
    )
}

fn toggle_pin_in(pins: &mut PinMap, task_id: &str, at: &str) {
    if pins.remove(task_id).is_none() {
        pins.insert(task_id.to_string(), at.to_string());
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ProjectSortMode {
    NameAsc,
    NameDesc,
    #[default]
    Recent,
}

impl ProjectSortMode {
    pub const ALL: [Self; 3] = [Self::Recent, Self::NameAsc, Self::NameDesc];

    pub const fn storage_value(self) -> &'static str {
        match self {
            Self::NameAsc => "name-asc",
            Self::NameDesc => "name-desc",
            Self::Recent => "recent",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::NameAsc => "Name (A–Z)",
            Self::NameDesc => "Name (Z–A)",
            Self::Recent => "Recent activity",
        }
    }
}

pub fn read_sort_mode(ui_state: &Map<String, Value>) -> ProjectSortMode {
    match ui_state.get(SORT_STORAGE_KEY).and_then(Value::as_str) {
        Some("name-asc") => ProjectSortMode::NameAsc,
        Some("name-desc") => ProjectSortMode::NameDesc,
        _ => ProjectSortMode::Recent,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinnedSessionKey {
    pub id: String,
    pub needs_input: bool,
    pub failed: bool,
}

pub fn sort_pinned(items: &mut [PinnedSessionKey], pins: &PinMap) {
    items.sort_by(|a, b| {
        let urgency = |item: &PinnedSessionKey| {
            if item.needs_input {
                0
            } else if item.failed {
                1
            } else {
                2
            }
        };
        urgency(a)
            .cmp(&urgency(b))
            .then_with(|| pin_millis(pins.get(&b.id)).cmp(&pin_millis(pins.get(&a.id))))
    });
}

fn pin_millis(value: Option<&String>) -> i64 {
    value
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.timestamp_millis())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collapsed(sections: &[SidebarSection]) -> CollapsedSections {
        sections.iter().copied().collect()
    }

    #[test]
    fn toggling_a_band_leaves_the_others_alone() {
        let mut state = CollapsedSections::new();
        toggle_collapsed_section(&mut state, SidebarSection::Projects);
        assert_eq!(state, collapsed(&[SidebarSection::Projects]));
        toggle_collapsed_section(&mut state, SidebarSection::Chats);
        assert_eq!(
            state,
            collapsed(&[SidebarSection::Projects, SidebarSection::Chats])
        );
        toggle_collapsed_section(&mut state, SidebarSection::Projects);
        assert_eq!(state, collapsed(&[SidebarSection::Chats]));
    }

    #[test]
    fn collapsed_bands_round_trip_through_the_ui_state() {
        let state = collapsed(&[SidebarSection::Pinned, SidebarSection::Sessions]);
        let mut ui_state = Map::new();
        ui_state.insert(
            COLLAPSED_SECTIONS_STORAGE_KEY.into(),
            collapsed_sections_value(&state),
        );
        assert_eq!(read_collapsed_sections(&ui_state), state);
    }

    #[test]
    fn inbox_results_stay_out_unless_a_boolean_turns_them_on() {
        let mut ui_state = Map::new();
        assert!(!read_inbox_results(&ui_state));
        for stale in [serde_json::json!("true"), serde_json::json!(1), Value::Null] {
            ui_state.insert(INBOX_RESULTS_STORAGE_KEY.into(), stale);
            assert!(!read_inbox_results(&ui_state));
        }
        ui_state.insert(INBOX_RESULTS_STORAGE_KEY.into(), Value::Bool(true));
        assert!(read_inbox_results(&ui_state));
    }

    #[test]
    fn an_unreadable_collapse_list_expands_everything() {
        let mut ui_state = Map::new();
        assert!(read_collapsed_sections(&ui_state).is_empty());
        for stale in [
            serde_json::json!(["projects", "inbox"]),
            serde_json::json!("projects"),
            serde_json::json!({"projects": true}),
            Value::Null,
        ] {
            ui_state.insert(COLLAPSED_SECTIONS_STORAGE_KEY.into(), stale);
            assert!(read_collapsed_sections(&ui_state).is_empty());
        }
    }

    #[test]
    fn pin_map_filters_invalid_values_and_toggle_matches_the_original() {
        let mut ui_state = Map::new();
        ui_state.insert(
            PIN_STORAGE_KEY.into(),
            serde_json::json!({"one":"2026-01-01T00:00:00Z","bad":3}),
        );
        assert_eq!(read_pins(&ui_state).len(), 1);
        assert!(!toggle_pin(&ui_state, "one", "later").contains_key("one"));
        assert_eq!(
            toggle_pin(&ui_state, "two", "2026-02-01T00:00:00Z")["two"],
            "2026-02-01T00:00:00Z"
        );
    }

    #[test]
    fn the_shared_coordinator_composes_mutations_against_stale_snapshots() {
        let cell = OnceLock::new();
        let first_window = Map::new();
        let after_first = SharedChoice::update(
            &cell,
            || read_pins(&first_window),
            |pins| toggle_pin_in(pins, "one", "first"),
        );
        assert_eq!(after_first.get("one").map(String::as_str), Some("first"));

        // The second window still holds the empty snapshot it started with; its
        // seed must not run a second time and wipe the first pin.
        let second_window = Map::new();
        let after_second = SharedChoice::update(
            &cell,
            || read_pins(&second_window),
            |pins| toggle_pin_in(pins, "two", "second"),
        );
        assert_eq!(after_second.get("one").map(String::as_str), Some("first"));
        assert_eq!(after_second.get("two").map(String::as_str), Some("second"));
        assert_eq!(SharedChoice::current(&cell), Some(after_second));
    }

    #[test]
    fn the_list_nests_until_the_ui_state_says_otherwise() {
        assert!(read_nest_delegations(&Map::new()));
    }

    #[test]
    fn the_persisted_nesting_choice_is_read_back() {
        for chosen in [false, true] {
            let mut ui_state = Map::new();
            ui_state.insert(NEST_DELEGATIONS_STORAGE_KEY.into(), Value::Bool(chosen));
            assert_eq!(read_nest_delegations(&ui_state), chosen);
        }
    }

    #[test]
    fn a_persisted_nesting_value_that_is_not_a_boolean_is_ignored() {
        let mut ui_state = Map::new();
        ui_state.insert(
            NEST_DELEGATIONS_STORAGE_KEY.into(),
            Value::String("no".into()),
        );
        assert!(read_nest_delegations(&ui_state));
    }

    #[test]
    fn a_nesting_change_wins_over_a_later_snapshot() {
        let cell = OnceLock::new();
        let stale = Map::new();
        SharedChoice::update(&cell, || read_nest_delegations(&stale), |nest| *nest = true);
        let mut lagging = Map::new();
        lagging.insert(NEST_DELEGATIONS_STORAGE_KEY.into(), Value::Bool(false));
        assert!(SharedChoice::current(&cell).unwrap_or_else(|| read_nest_delegations(&lagging)));
    }

    #[test]
    fn urgent_pins_float_then_equal_urgency_uses_newest_pin_time() {
        let mut pins = PinMap::new();
        pins.insert("older".into(), "2026-01-01T00:00:00Z".into());
        pins.insert("newer".into(), "2026-02-01T00:00:00Z".into());
        pins.insert("failed".into(), "2025-01-01T00:00:00Z".into());
        pins.insert("waiting".into(), "2024-01-01T00:00:00Z".into());
        let mut items = vec![
            PinnedSessionKey {
                id: "older".into(),
                needs_input: false,
                failed: false,
            },
            PinnedSessionKey {
                id: "failed".into(),
                needs_input: false,
                failed: true,
            },
            PinnedSessionKey {
                id: "waiting".into(),
                needs_input: true,
                failed: false,
            },
            PinnedSessionKey {
                id: "newer".into(),
                needs_input: false,
                failed: false,
            },
        ];
        sort_pinned(&mut items, &pins);
        assert_eq!(
            items
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            ["waiting", "failed", "newer", "older"]
        );
    }

    #[test]
    fn sort_mode_rejects_unknown_persisted_values() {
        let mut ui_state = Map::new();
        ui_state.insert(SORT_STORAGE_KEY.into(), Value::String("unknown".into()));
        assert_eq!(read_sort_mode(&ui_state), ProjectSortMode::Recent);
        ui_state.insert(SORT_STORAGE_KEY.into(), Value::String("name-desc".into()));
        assert_eq!(read_sort_mode(&ui_state), ProjectSortMode::NameDesc);
    }
}
