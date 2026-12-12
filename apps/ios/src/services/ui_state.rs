//! The desktop's UI state (`/rpc/ui-state`): one JSON object keyed by the
//! desktop's storage keys. `PUT` takes a partial object (null deletes a key)
//! and answers the whole state. The session list's shared preferences, the
//! open projects and the onboarding flag live there.
use super::Client;
use crate::api::ApiError;
use chrono::{DateTime, SecondsFormat, Utc};
use mobile_link::client::RawRequest;
use mobile_link::routes;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use tokio::sync::watch;

/// How sessions are ordered inside each left-panel group.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum SessionSortMode {
    #[default]
    Recent,
    NameAscending,
    NameDescending,
}

impl SessionSortMode {
    pub const ALL: [Self; 3] = [Self::Recent, Self::NameAscending, Self::NameDescending];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recent => "recent",
            Self::NameAscending => "name-asc",
            Self::NameDescending => "name-desc",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == raw)
    }

    /// The desktop's labels (en.ts sortProjects*).
    pub fn label(self) -> &'static str {
        match self {
            Self::Recent => "Recent activity",
            Self::NameAscending => "Name (A→Z)",
            Self::NameDescending => "Name (Z→A)",
        }
    }
}

/// The three fixed bands of the left panel, in the desktop's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SessionListSection {
    Pinned,
    Projects,
    Chats,
}

impl SessionListSection {
    pub const ALL: [Self; 3] = [Self::Pinned, Self::Projects, Self::Chats];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pinned => "pinned",
            Self::Projects => "projects",
            Self::Chats => "chats",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Pinned => "Pinned",
            Self::Projects => "Projects",
            Self::Chats => "Chats",
        }
    }
}

/// The desktop's keys.
pub mod keys {
    pub const PINS: &str = "workspace-layout:pinned-sessions:v1";
    pub const VIEWED_AT: &str = "session:read-state:v1";
    pub const SORT_MODE: &str = "workspace-layout:projects-sort-mode:v1";
    pub const COLLAPSED_SECTIONS: &str = "workspace-layout:projects-collapsed-sections:v1";
    pub const NEST_DELEGATIONS: &str = "workspace-layout:nest-delegations:v1";
    pub const SESSION_ICONS: &str = "workspace-layout:session-icons:v1";
    /// The desktop's "setup finished" flag (onboarding/use-onboarding.ts).
    pub const ONBOARDING_COMPLETE: &str = "chro:setup-onboarding-complete";
}

/// The session list's view preferences, shared with the desktop.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SessionListPreferences {
    /// Session id to pin time.
    pub pins: HashMap<String, DateTime<Utc>>,
    /// Session id to last view, the read watermark.
    pub viewed_at: HashMap<String, DateTime<Utc>>,
    pub sort_mode: SessionSortMode,
    pub collapsed_sections: BTreeSet<SessionListSection>,
    /// Settings → Workspace; off unless set.
    pub nest_delegations: bool,
    /// Rows lead with the session's icon; on unless set.
    pub session_icons: bool,
}

impl SessionListPreferences {
    pub fn from_ui_state(state: &Map<String, Value>) -> Self {
        let collapsed_sections = state
            .get(keys::COLLAPSED_SECTIONS)
            .and_then(Value::as_array)
            .map(|names| {
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(|name| {
                        SessionListSection::ALL
                            .into_iter()
                            .find(|s| s.as_str() == name)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            pins: date_map(state.get(keys::PINS)),
            viewed_at: date_map(state.get(keys::VIEWED_AT)),
            sort_mode: state
                .get(keys::SORT_MODE)
                .and_then(Value::as_str)
                .and_then(SessionSortMode::parse)
                .unwrap_or_default(),
            collapsed_sections,
            nest_delegations: state
                .get(keys::NEST_DELEGATIONS)
                .and_then(Value::as_bool)
                .unwrap_or(false),
            session_icons: state
                .get(keys::SESSION_ICONS)
                .and_then(Value::as_bool)
                .unwrap_or(true),
        }
    }
}

/// `new Date().toISOString()`, as the desktop stores pin and read times.
pub fn iso_string(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn date_map(value: Option<&Value>) -> HashMap<String, DateTime<Utc>> {
    value
        .and_then(Value::as_object)
        .map(|object| {
            object
                .iter()
                .filter_map(|(id, at)| {
                    let at = DateTime::parse_from_rfc3339(at.as_str()?).ok()?;
                    Some((id.clone(), at.with_timezone(&Utc)))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The UI state as last read or written, and whether it is the host's yet
/// (before the first read it is empty, which is not a host with nothing set).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiSnapshot {
    pub state: Arc<Map<String, Value>>,
    pub loaded: bool,
}

impl UiSnapshot {
    pub fn preferences(&self) -> SessionListPreferences {
        SessionListPreferences::from_ui_state(&self.state)
    }

    pub fn value(&self, key: &str) -> Option<&Value> {
        self.state.get(key)
    }
}

/// The active desktop's UI state; clones share it.
#[derive(Clone)]
pub struct UiStateService {
    client: Client,
    snapshot: Arc<watch::Sender<UiSnapshot>>,
}

#[derive(Deserialize)]
struct Envelope {
    ui_state: Map<String, Value>,
}

impl UiStateService {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            snapshot: Arc::new(watch::channel(UiSnapshot::default()).0),
        }
    }

    pub fn snapshot(&self) -> UiSnapshot {
        self.snapshot.borrow().clone()
    }

    /// Changes of the snapshot; `changed()` may be awaited on any executor.
    pub fn changes(&self) -> watch::Receiver<UiSnapshot> {
        self.snapshot.subscribe()
    }

    /// Reads the desktop's state and adopts it.
    pub async fn reload(&self) -> Result<Map<String, Value>, ApiError> {
        let state = self.fetch().await?;
        self.replace(state.clone());
        Ok(state)
    }

    async fn fetch(&self) -> Result<Map<String, Value>, ApiError> {
        let envelope: Envelope = self
            .client
            .json(RawRequest::route(&routes::UI_STATE, &[]))
            .await?;
        Ok(envelope.ui_state)
    }

    fn replace(&self, state: Map<String, Value>) {
        self.snapshot.send_replace(UiSnapshot {
            state: Arc::new(state),
            loaded: true,
        });
    }

    /// Writes `changes` (None deletes) and adopts the state the desktop
    /// answers. The local copy changes first so the screens update at once; a
    /// failed write reads the desktop's state again.
    pub async fn write(&self, changes: Vec<(&str, Option<Value>)>) -> Result<(), ApiError> {
        self.snapshot.send_modify(|snapshot| {
            let mut state = (*snapshot.state).clone();
            for (key, value) in &changes {
                match value {
                    Some(value) => state.insert((*key).to_owned(), value.clone()),
                    None => state.remove(*key),
                };
            }
            snapshot.state = Arc::new(state);
        });
        let payload: Map<String, Value> = changes
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value.unwrap_or(Value::Null)))
            .collect();
        let request = RawRequest::route(&routes::UI_STATE_UPDATE, &[]).body(&payload);
        match self.client.json::<Envelope>(request).await {
            Ok(envelope) => {
                self.replace(envelope.ui_state);
                Ok(())
            }
            Err(error) => {
                let _ = self.reload().await;
                Err(error)
            }
        }
    }

    /// One key's new value computed from its current one. The local copy
    /// changes before the first await, so quick successive changes each see
    /// the previous one.
    async fn update(
        &self,
        key: &'static str,
        change: impl FnOnce(Option<&Value>) -> Option<Option<Value>>,
    ) -> Result<(), ApiError> {
        let next = change(self.snapshot().value(key));
        match next {
            Some(value) => self.write(vec![(key, value)]).await,
            None => Ok(()),
        }
    }

    /// Pin when unpinned (at `now`), unpin when pinned.
    pub async fn toggle_pin(&self, session_id: &str, now: DateTime<Utc>) -> Result<(), ApiError> {
        self.update(keys::PINS, |pins| {
            let mut pins = pins.and_then(Value::as_object).cloned().unwrap_or_default();
            if pins.remove(session_id).is_none() {
                pins.insert(session_id.to_owned(), Value::String(iso_string(now)));
            }
            Some(Some(Value::Object(pins)))
        })
        .await
    }

    /// Records that the user has just seen a session, clearing its unread
    /// mark. The watermark only moves forward.
    pub async fn mark_viewed(&self, session_id: &str, now: DateTime<Utc>) -> Result<(), ApiError> {
        self.update(keys::VIEWED_AT, |marks| {
            let mut marks = marks
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let previous = date_map(Some(&Value::Object(marks.clone())))
                .get(session_id)
                .copied();
            if previous.is_some_and(|previous| previous >= now) {
                return None;
            }
            marks.insert(session_id.to_owned(), Value::String(iso_string(now)));
            Some(Some(Value::Object(marks)))
        })
        .await
    }

    pub async fn set_sort_mode(&self, mode: SessionSortMode) -> Result<(), ApiError> {
        self.write(vec![(keys::SORT_MODE, Some(Value::from(mode.as_str())))])
            .await
    }

    /// The collapsed sections, in the desktop's section order.
    pub async fn set_collapsed_sections(
        &self,
        sections: &BTreeSet<SessionListSection>,
    ) -> Result<(), ApiError> {
        let names = SessionListSection::ALL
            .into_iter()
            .filter(|s| sections.contains(s))
            .map(|s| Value::from(s.as_str()))
            .collect();
        self.write(vec![(keys::COLLAPSED_SECTIONS, Some(Value::Array(names)))])
            .await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mobile_link::client::testing::{default_answer, ok, FakeDesk, Received};
    use serde_json::json;
    use std::sync::Mutex;

    pub async fn client(desk: &FakeDesk) -> Client {
        let link = desk.link(&desk.offer().device_token);
        link.start();
        Client::new(link, tokio::runtime::Handle::current())
    }

    pub fn router(r: &Received) -> Option<(&str, &str)> {
        (r.method == "request").then(|| {
            (
                r.params["method"].as_str().unwrap_or(""),
                r.params["path"].as_str().unwrap_or(""),
            )
        })
    }

    pub fn reply(
        r: &Received,
        status: u16,
        body: Value,
    ) -> Vec<mobile_link::client::testing::Answer> {
        vec![ok(&r.id, json!({"status": status, "body": body}))]
    }

    /// A desk whose UI state is `state`, answering reads and merging writes.
    pub fn ui_state_desk(desk: &FakeDesk, state: Value) {
        let shared = Arc::new(Mutex::new(state));
        desk.answer(move |r| match router(r) {
            Some(("GET", "/rpc/ui-state")) => {
                reply(r, 200, json!({"ui_state": shared.lock().unwrap().clone()}))
            }
            Some(("PUT", "/rpc/ui-state")) => {
                let mut state = shared.lock().unwrap();
                for (key, value) in r.params["body"].as_object().unwrap() {
                    if value.is_null() {
                        state.as_object_mut().unwrap().remove(key);
                    } else {
                        state[key] = value.clone();
                    }
                }
                reply(r, 200, json!({"ui_state": state.clone()}))
            }
            _ => default_answer(r),
        });
    }

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn preferences_read_the_desktop_keys_with_their_defaults() {
        let empty = SessionListPreferences::from_ui_state(&Map::new());
        assert_eq!(empty.sort_mode, SessionSortMode::Recent);
        assert!(!empty.nest_delegations);
        assert!(empty.session_icons);
        let state = json!({
            keys::PINS: {"s1": "2026-12-01T10:00:00.000Z", "bad": 3},
            keys::VIEWED_AT: {"s2": "2026-12-02T10:00:00Z"},
            keys::SORT_MODE: "name-desc",
            keys::COLLAPSED_SECTIONS: ["chats", "nope", "pinned"],
            keys::NEST_DELEGATIONS: true,
            keys::SESSION_ICONS: false,
        });
        let preferences = SessionListPreferences::from_ui_state(state.as_object().unwrap());
        assert_eq!(preferences.pins.len(), 1);
        assert_eq!(preferences.pins["s1"], at("2026-12-01T10:00:00Z"));
        assert_eq!(preferences.viewed_at["s2"], at("2026-12-02T10:00:00Z"));
        assert_eq!(preferences.sort_mode, SessionSortMode::NameDescending);
        assert_eq!(
            preferences
                .collapsed_sections
                .into_iter()
                .collect::<Vec<_>>(),
            [SessionListSection::Pinned, SessionListSection::Chats]
        );
        assert!(preferences.nest_delegations);
        assert!(!preferences.session_icons);
    }

    #[tokio::test(start_paused = true)]
    async fn pins_toggle_and_the_read_mark_only_moves_forward() {
        let desk = FakeDesk::new();
        ui_state_desk(
            &desk,
            json!({keys::VIEWED_AT: {"s1": "2026-12-03T00:00:00.000Z"}}),
        );
        let ui = UiStateService::new(client(&desk).await);
        assert!(!ui.snapshot().loaded);
        ui.reload().await.unwrap();
        assert!(ui.snapshot().loaded);

        let now = at("2026-12-04T09:30:00Z");
        ui.toggle_pin("s1", now).await.unwrap();
        assert_eq!(ui.snapshot().preferences().pins["s1"], now);
        let put = desk.received("request").last().unwrap().params.clone();
        assert_eq!(put["method"], "PUT");
        assert_eq!(put["body"][keys::PINS]["s1"], "2026-12-04T09:30:00.000Z");
        ui.toggle_pin("s1", now).await.unwrap();
        assert!(ui.snapshot().preferences().pins.is_empty());

        let writes = desk.received("request").len();
        ui.mark_viewed("s1", at("2026-12-01T00:00:00Z"))
            .await
            .unwrap();
        assert_eq!(
            desk.received("request").len(),
            writes,
            "an older view is not written"
        );
        ui.mark_viewed("s1", now).await.unwrap();
        assert_eq!(ui.snapshot().preferences().viewed_at["s1"], now);

        ui.set_sort_mode(SessionSortMode::NameAscending)
            .await
            .unwrap();
        ui.set_collapsed_sections(&[SessionListSection::Chats, SessionListSection::Pinned].into())
            .await
            .unwrap();
        let preferences = ui.snapshot().preferences();
        assert_eq!(preferences.sort_mode, SessionSortMode::NameAscending);
        let put = desk.received("request").last().unwrap().params.clone();
        assert_eq!(
            put["body"][keys::COLLAPSED_SECTIONS],
            json!(["pinned", "chats"])
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_write_reads_the_desktop_state_again() {
        let desk = FakeDesk::new();
        desk.answer(|r| match router(r) {
            Some(("GET", "/rpc/ui-state")) => {
                reply(r, 200, json!({"ui_state": {keys::SORT_MODE: "name-asc"}}))
            }
            Some(("PUT", "/rpc/ui-state")) => reply(r, 500, json!({"message": "disk full"})),
            _ => default_answer(r),
        });
        let ui = UiStateService::new(client(&desk).await);
        let error = ui
            .set_sort_mode(SessionSortMode::NameDescending)
            .await
            .unwrap_err();
        assert_eq!(error.message, "disk full");
        assert_eq!(
            ui.snapshot().preferences().sort_mode,
            SessionSortMode::NameAscending
        );
    }
}
