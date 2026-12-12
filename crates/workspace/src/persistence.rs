//! Versioned, repairable serialization for pane layouts and global dock state.
//! Disk I/O lives in the app crate; this module owns only the portable schema.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::{
    BrowserViewId, LeftDockPanel, PaneId, PaneLayout, PaneLeaf, PaneNode, PaneSplit,
    RightDockPanel, SplitDirection, SplitId, Tab, TabId, TabKind, WorkspaceChromeState,
};

pub const WORKSPACE_UI_SCHEMA_VERSION: u32 = 2;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceUiState {
    #[serde(default)]
    pub layouts: BTreeMap<String, PaneLayout>,
    #[serde(default)]
    pub chrome: WorkspaceChromeState,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OriginalUiStateMigration {
    pub state: WorkspaceUiState,
    pub migrated_layouts: usize,
    pub migrated_global_dock: bool,
    pub warnings: Vec<String>,
}

impl OriginalUiStateMigration {
    pub fn changed(&self) -> bool {
        self.migrated_layouts > 0 || self.migrated_global_dock
    }
}

/// Import the pinned renderer's backend UI-state layout keys into the native
/// workspace document. Current native entries always win, so this is safe to
/// invoke more than once while an upgrade launch is hydrating.
pub fn migrate_original_ui_state(
    ui_state: &serde_json::Map<String, Value>,
    project_paths: &BTreeMap<String, String>,
    existing: &WorkspaceUiState,
) -> OriginalUiStateMigration {
    let mut migration = OriginalUiStateMigration {
        state: existing.clone(),
        ..OriginalUiStateMigration::default()
    };
    for (project_id, path) in project_paths {
        if path.trim().is_empty() || migration.state.layouts.contains_key(path) {
            continue;
        }
        let key = format!("workspace-layout:layout:v2:{project_id}");
        let Some(value) = ui_state.get(&key) else {
            continue;
        };
        match original_layout(value) {
            Ok(layout) => {
                migration.state.layouts.insert(path.clone(), layout);
                migration.migrated_layouts += 1;
            }
            Err(error) => migration.warnings.push(format!("{key}: {error}")),
        }
    }

    if migration.state.chrome == WorkspaceChromeState::default() {
        let left = ui_state
            .get("workspace-layout:dock:v1")
            .or_else(|| legacy_project_dock(ui_state, "workspace-layout:dock:v1:"));
        let right = ui_state
            .get("workspace-layout:right-dock:v1")
            .or_else(|| legacy_project_dock(ui_state, "workspace-layout:right-dock:v1:"));
        let mut changed = false;
        if let Some(dock) = left.and_then(original_dock) {
            migration.state.chrome.left_dock.width = dock.width;
            migration.state.chrome.left_dock.collapsed = dock.collapsed;
            migration.state.chrome.left_dock.active_panel =
                (!dock.collapsed).then_some(LeftDockPanel::Projects);
            changed = true;
        }
        if let Some(dock) = right.and_then(original_dock) {
            migration.state.chrome.right_dock.width = dock.width;
            migration.state.chrome.right_dock.collapsed = dock.collapsed;
            migration.state.chrome.right_dock.active_panel = match dock.active_panel.as_deref() {
                Some("filetree" | "agent") => Some(RightDockPanel::FileTree),
                Some("search") => Some(RightDockPanel::Search),
                Some("source-control") => Some(RightDockPanel::SourceControl),
                _ => None,
            };
            changed = true;
        }
        migration.state.chrome.repair();
        migration.migrated_global_dock = changed;
    }
    migration
}

fn legacy_project_dock<'a>(
    ui_state: &'a serde_json::Map<String, Value>,
    prefix: &str,
) -> Option<&'a Value> {
    ui_state
        .iter()
        .find_map(|(key, value)| key.starts_with(prefix).then_some(value))
}

struct OriginalDock {
    active_panel: Option<String>,
    width: f32,
    collapsed: bool,
}

fn original_dock(value: &Value) -> Option<OriginalDock> {
    let value = value.as_object()?;
    (value.get("version")?.as_u64()? == 1).then_some(())?;
    let dock = value.get("dock")?.as_object()?;
    Some(OriginalDock {
        active_panel: dock
            .get("activePanel")
            .and_then(Value::as_str)
            .map(str::to_owned),
        width: dock.get("width").and_then(Value::as_f64).unwrap_or(280.0) as f32,
        collapsed: dock
            .get("collapsed")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn original_layout(value: &Value) -> Result<PaneLayout, String> {
    let wrapper = value
        .as_object()
        .ok_or_else(|| "layout wrapper is not an object".to_string())?;
    if wrapper.get("version").and_then(Value::as_u64) != Some(2) {
        return Err("layout wrapper is not schema v2".into());
    }
    let layout = wrapper
        .get("layout")
        .and_then(Value::as_object)
        .ok_or_else(|| "layout payload is missing".to_string())?;
    let mut pane_ids = HashMap::new();
    let root = original_node(
        layout
            .get("root")
            .ok_or_else(|| "layout root is missing".to_string())?,
        &mut pane_ids,
    )?;
    let focused_pane_id = layout
        .get("focusedPaneId")
        .and_then(Value::as_str)
        .and_then(|id| pane_ids.get(id).copied())
        .unwrap_or_else(|| match &root {
            PaneNode::Leaf(leaf) => leaf.id,
            PaneNode::Split(split) => first_pane_id(&split.children[0]),
        });
    let mut layout = PaneLayout::default();
    layout.root = root;
    layout.focused_pane_id = focused_pane_id;
    layout.repair();
    Ok(layout)
}

fn first_pane_id(node: &PaneNode) -> PaneId {
    match node {
        PaneNode::Leaf(leaf) => leaf.id,
        PaneNode::Split(split) => first_pane_id(&split.children[0]),
    }
}

fn original_node(
    value: &Value,
    pane_ids: &mut HashMap<String, PaneId>,
) -> Result<PaneNode, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "pane node is not an object".to_string())?;
    let original_id = object
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "pane node id is missing".to_string())?;
    match object.get("type").and_then(Value::as_str) {
        Some("leaf") => {
            let id = PaneId::new();
            pane_ids.insert(original_id.to_string(), id);
            let mut tab_ids = HashMap::new();
            let tabs = object
                .get("tabs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|value| original_tab(value, &mut tab_ids))
                .collect::<Vec<_>>();
            let active_tab_id = object
                .get("activeTabId")
                .and_then(Value::as_str)
                .and_then(|id| tab_ids.get(id).copied())
                .or_else(|| tabs.first().map(|tab| tab.id));
            Ok(PaneNode::Leaf(PaneLeaf {
                id,
                tabs,
                active_tab_id,
            }))
        }
        Some("split") => {
            let children = object
                .get("children")
                .and_then(Value::as_array)
                .filter(|children| children.len() == 2)
                .ok_or_else(|| "split must have exactly two children".to_string())?;
            let first = original_node(&children[0], pane_ids)?;
            let second = original_node(&children[1], pane_ids)?;
            let sizes = object
                .get("sizes")
                .and_then(Value::as_array)
                .filter(|sizes| sizes.len() == 2)
                .map(|sizes| {
                    [
                        sizes[0].as_f64().unwrap_or(50.0) as f32,
                        sizes[1].as_f64().unwrap_or(50.0) as f32,
                    ]
                })
                .unwrap_or([50.0, 50.0]);
            Ok(PaneNode::Split(PaneSplit {
                id: SplitId::new(),
                direction: match object.get("direction").and_then(Value::as_str) {
                    Some("v") => SplitDirection::Vertical,
                    _ => SplitDirection::Horizontal,
                },
                sizes,
                children: Box::new([first, second]),
            }))
        }
        _ => Err("pane node has an unknown type".into()),
    }
}

fn original_tab(value: &Value, tab_ids: &mut HashMap<String, TabId>) -> Tab {
    let object = value.as_object();
    let original_id = object
        .and_then(|object| object.get("id"))
        .and_then(Value::as_str)
        .unwrap_or("invalid");
    let id = TabId::new();
    tab_ids.insert(original_id.to_string(), id);
    let raw_kind = object
        .and_then(|object| object.get("kind"))
        .cloned()
        .unwrap_or(Value::Null);
    let kind = original_tab_kind(&raw_kind);
    let title = object
        .and_then(|object| object.get("title"))
        .and_then(Value::as_str)
        .filter(|title| !title.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| kind.default_title());
    Tab {
        id,
        kind,
        title,
        icon_name: object
            .and_then(|object| object.get("iconName"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        pinned: object
            .and_then(|object| object.get("pinned"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        dirty: object
            .and_then(|object| object.get("dirty"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        loading: false,
    }
}

fn original_tab_kind(value: &Value) -> TabKind {
    let object = value.as_object();
    let kind = object
        .and_then(|object| object.get("type"))
        .and_then(Value::as_str)
        .unwrap_or("invalid");
    match kind {
        "overview" => TabKind::Overview,
        "session" => TabKind::Session {
            task_id: original_id_field(object, "taskId"),
            run_id: original_id_field(object, "runId"),
        },
        "file" => object
            .and_then(|object| object.get("path"))
            .and_then(Value::as_str)
            .map(|path| TabKind::File {
                path: path.to_string(),
                task_run_id: original_id_field(object, "taskRunId"),
            })
            .unwrap_or_else(|| recovery_tab_kind(kind, value)),
        "diff" => original_id_field(object, "runId")
            .map(|run_id| TabKind::Diff { run_id })
            .unwrap_or_else(|| recovery_tab_kind(kind, value)),
        "project-diff" => original_id_field(object, "projectId")
            .map(|project_id| TabKind::ProjectDiff { project_id })
            .unwrap_or_else(|| recovery_tab_kind(kind, value)),
        // The retired screencast browser pane opens as the native browser.
        "browser" | "cdp-browser" => TabKind::Browser {
            browser_id: object
                .and_then(|object| object.get("browserId"))
                .and_then(Value::as_str)
                .map(|_| BrowserViewId::new()),
            url: object
                .and_then(|object| object.get("url"))
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        "settings" => TabKind::Settings,
        "skills" => TabKind::Skills,
        "automations" => TabKind::Automations,
        "gallery" => TabKind::Gallery {
            task_run_id: original_id_field(object, "taskRunId"),
        },
        _ => recovery_tab_kind(kind, value),
    }
}

fn original_id_field<T: serde::de::DeserializeOwned>(
    object: Option<&serde_json::Map<String, Value>>,
    field: &str,
) -> Option<T> {
    object
        .and_then(|object| object.get(field))
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
}

fn recovery_tab_kind(kind: &str, value: &Value) -> TabKind {
    TabKind::Recovery {
        original_type: kind.to_string(),
        payload: value.clone(),
    }
}

impl WorkspaceUiState {
    pub fn repair(&mut self) -> bool {
        let mut changed = false;
        for layout in self.layouts.values_mut() {
            changed |= layout.repair();
        }
        let before = self.chrome.clone();
        self.chrome.repair();
        changed || before != self.chrome
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PersistedWorkspaceUi {
    pub version: u32,
    pub state: WorkspaceUiState,
}

impl PersistedWorkspaceUi {
    pub fn current(state: WorkspaceUiState) -> Self {
        Self {
            version: WORKSPACE_UI_SCHEMA_VERSION,
            state,
        }
    }

    pub fn decode(raw: &str) -> Result<Self, WorkspacePersistenceError> {
        let mut document: Value = serde_json::from_str(raw)?;
        let version = document
            .get("version")
            .and_then(Value::as_u64)
            .and_then(|version| u32::try_from(version).ok())
            .unwrap_or(1);
        match version {
            1 => migrate_v1_to_v2(&mut document),
            WORKSPACE_UI_SCHEMA_VERSION => {}
            unsupported => {
                return Err(WorkspacePersistenceError::UnsupportedVersion(unsupported));
            }
        }
        recover_unknown_tab_kinds(&mut document);
        let mut persisted: Self = serde_json::from_value(document)?;
        persisted.state.repair();
        Ok(persisted)
    }

    pub fn encode_pretty(&self) -> Result<Vec<u8>, WorkspacePersistenceError> {
        Ok(serde_json::to_vec_pretty(self)?)
    }
}

fn migrate_v1_to_v2(document: &mut Value) {
    let Some(root) = document.as_object_mut() else {
        return;
    };
    if !root.contains_key("state") {
        let layouts = root
            .remove("layouts")
            .unwrap_or_else(|| Value::Object(Default::default()));
        let chrome = root
            .remove("chrome")
            .unwrap_or_else(|| Value::Object(Default::default()));
        root.insert(
            "state".into(),
            serde_json::json!({"layouts": layouts, "chrome": chrome}),
        );
    }
    root.insert("version".into(), Value::from(WORKSPACE_UI_SCHEMA_VERSION));
}

/// A kind this build cannot read (a newer surface, or a payload missing a
/// field) is kept verbatim as recovery instead of failing the whole layout,
/// and a recovered kind comes back once a later build reads it.
fn readable_tab_kind(kind: Value) -> Value {
    let reads = |kind: &Value| {
        serde_json::from_value::<TabKind>(kind.clone())
            .is_ok_and(|kind| !matches!(kind, TabKind::Recovery { .. }))
    };
    if kind.get("type").and_then(Value::as_str) == Some("recovery") {
        return match kind.get("payload") {
            Some(payload) if reads(payload) => payload.clone(),
            _ => kind,
        };
    }
    if reads(&kind) {
        return kind;
    }
    let original_type = kind
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("invalid")
        .to_owned();
    serde_json::json!({
        "type": "recovery",
        "original_type": original_type,
        "payload": kind
    })
}

fn recover_unknown_tab_kinds(value: &mut Value) {
    match value {
        Value::Array(values) => {
            for value in values {
                recover_unknown_tab_kinds(value);
            }
        }
        Value::Object(object) => {
            let looks_like_tab = object.contains_key("id")
                && object.contains_key("title")
                && object.contains_key("kind");
            if looks_like_tab {
                if let Some(kind) = object.get_mut("kind") {
                    *kind = readable_tab_kind(kind.take());
                }
            }
            for (key, value) in object {
                if key != "kind" {
                    recover_unknown_tab_kinds(value);
                }
            }
        }
        _ => {}
    }
}

#[derive(Debug, Error)]
pub enum WorkspacePersistenceError {
    #[error("invalid workspace UI document: {0}")]
    Json(#[from] serde_json::Error),
    #[error("workspace UI schema v{0} is not supported")]
    UnsupportedVersion(u32),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Tab, TabKind};

    #[test]
    fn current_schema_round_trips_layout_and_global_chrome() {
        let mut state = WorkspaceUiState::default();
        state.layouts.insert(
            "/repo".into(),
            PaneLayout::with_tab(Tab::new(TabKind::Overview)),
        );
        state.chrome.left_dock.set_width(344.0);
        let encoded = PersistedWorkspaceUi::current(state.clone())
            .encode_pretty()
            .expect("encode");
        let decoded = PersistedWorkspaceUi::decode(
            std::str::from_utf8(&encoded).expect("workspace JSON is UTF-8"),
        )
        .expect("decode");
        assert_eq!(decoded.version, WORKSPACE_UI_SCHEMA_VERSION);
        assert_eq!(decoded.state, state);
    }

    #[test]
    fn saved_directory_agent_layout_restores_files_and_the_existing_session() {
        let mut state = WorkspaceUiState::default();
        let tab = Tab::new(TabKind::Session {
            task_id: None,
            run_id: None,
        });
        state
            .layouts
            .insert("/repo".into(), PaneLayout::with_tab(tab.clone()));
        let mut document = serde_json::to_value(PersistedWorkspaceUi::current(state)).unwrap();
        document["state"]["layouts"]["/repo"]["root"]["tabs"][0]["home_dir"] =
            Value::from("src/deep");
        document["state"]["chrome"]["right_dock"]["active_panel"] = Value::from("agent");
        document["state"]["chrome"]["right_dock"]["collapsed"] = Value::Bool(false);

        let decoded = PersistedWorkspaceUi::decode(&document.to_string())
            .expect("load a workspace saved with the removed panel");
        assert_eq!(decoded.state.layouts["/repo"].active_tab(), Some(&tab));
        assert_eq!(
            decoded.state.chrome.right_dock.active_panel,
            Some(RightDockPanel::FileTree)
        );
        assert!(!decoded.state.chrome.right_dock.collapsed);
        let saved = decoded.encode_pretty().unwrap();
        let restored = PersistedWorkspaceUi::decode(std::str::from_utf8(&saved).unwrap()).unwrap();
        assert_eq!(restored, decoded);
    }

    #[test]
    fn imported_directory_agent_layout_restores_files_and_the_existing_session() {
        let ui_state = serde_json::from_value(serde_json::json!({
            "workspace-layout:layout:v2:project-1": {
                "version": 2,
                "layout": {
                    "focusedPaneId": "leaf-1",
                    "root": {
                        "type": "leaf",
                        "id": "leaf-1",
                        "activeTabId": "tab-1",
                        "tabs": [{
                            "id": "tab-1",
                            "kind": {"type": "session"},
                            "title": "Saved draft",
                            "home_dir": "src/deep",
                            "homeDir": "src/deep"
                        }]
                    }
                }
            },
            "workspace-layout:right-dock:v1": {
                "version": 1,
                "dock": {"activePanel": "agent", "width": 410, "collapsed": false}
            }
        }))
        .unwrap();
        let paths = BTreeMap::from([("project-1".into(), "/repo".into())]);
        let migration = migrate_original_ui_state(&ui_state, &paths, &WorkspaceUiState::default());
        assert!(migration.warnings.is_empty());
        assert_eq!(migration.migrated_layouts, 1);
        assert!(migration.migrated_global_dock);
        let tab = migration.state.layouts["/repo"].active_tab().unwrap();
        assert_eq!(tab.title, "Saved draft");
        assert_eq!(
            tab.kind,
            TabKind::Session {
                task_id: None,
                run_id: None
            }
        );
        assert_eq!(
            migration.state.chrome.right_dock.active_panel,
            Some(RightDockPanel::FileTree)
        );
        assert!(!migration.state.chrome.right_dock.collapsed);
    }

    #[test]
    fn legacy_schema_is_migrated_without_discarding_layouts() {
        let mut state = WorkspaceUiState::default();
        state.layouts.insert(
            "/legacy".into(),
            PaneLayout::with_tab(Tab::new(TabKind::Overview)),
        );
        let raw = serde_json::json!({"version": 1, "state": state}).to_string();
        let decoded = PersistedWorkspaceUi::decode(&raw).expect("migrate v1 layout");
        assert_eq!(decoded.version, WORKSPACE_UI_SCHEMA_VERSION);
        assert!(decoded.state.layouts.contains_key("/legacy"));
    }

    #[test]
    fn flat_legacy_schema_is_wrapped_and_migrated() {
        let raw = r#"{"version":1,"layouts":{},"chrome":{}}"#;
        let decoded = PersistedWorkspaceUi::decode(raw).expect("migrate flat v1 layout");
        assert_eq!(decoded.version, WORKSPACE_UI_SCHEMA_VERSION);
        assert!(decoded.state.layouts.is_empty());
    }

    #[test]
    fn future_layout_schema_is_rejected_explicitly() {
        let raw = r#"{"version":99,"state":{"layouts":{},"chrome":{}}}"#;
        assert!(matches!(
            PersistedWorkspaceUi::decode(raw),
            Err(WorkspacePersistenceError::UnsupportedVersion(99))
        ));
    }

    #[test]
    fn every_current_tab_kind_restores_as_itself() {
        let kinds = [
            TabKind::Overview,
            TabKind::Session {
                task_id: None,
                run_id: None,
            },
            TabKind::File {
                path: "README.md".into(),
                task_run_id: None,
            },
            TabKind::Browser {
                browser_id: None,
                url: Some("https://example.com".into()),
            },
            TabKind::Terminal {
                terminal_id: uuid::Uuid::nil(),
                cwd: "/repo".into(),
            },
            TabKind::Settings,
            TabKind::Skills,
            TabKind::Automations,
            TabKind::Gallery { task_run_id: None },
        ];
        for kind in kinds {
            let mut state = WorkspaceUiState::default();
            state
                .layouts
                .insert("/repo".into(), PaneLayout::with_tab(Tab::new(kind.clone())));
            let encoded = PersistedWorkspaceUi::current(state)
                .encode_pretty()
                .expect("encode workspace state");
            let decoded = PersistedWorkspaceUi::decode(
                std::str::from_utf8(&encoded).expect("encoded state is UTF-8"),
            )
            .expect("decode workspace state");
            let restored = &decoded.state.layouts["/repo"]
                .active_tab()
                .expect("restored tab")
                .kind;
            assert_eq!(restored, &kind, "{} did not restore", kind.logical_key());
        }
    }

    /// The retired screencast browser pane is restored as the native
    /// browser at the address it showed, in both stored formats.
    #[test]
    fn a_saved_screencast_browser_tab_restores_as_the_native_browser() {
        let mut state = WorkspaceUiState::default();
        state.layouts.insert(
            "/repo".into(),
            PaneLayout::with_tab(Tab::new(TabKind::Overview)),
        );
        let mut document = serde_json::to_value(PersistedWorkspaceUi::current(state))
            .expect("serialize current workspace state");
        document["state"]["layouts"]["/repo"]["root"]["tabs"][0]["kind"] = serde_json::json!({
            "type": "cdp-browser",
            "browser_id": null,
            "url": "https://example.com/docs"
        });
        let decoded = PersistedWorkspaceUi::decode(&document.to_string())
            .expect("decode a layout saved with the screencast browser");
        assert_eq!(
            decoded.state.layouts["/repo"]
                .active_tab()
                .map(|tab| &tab.kind),
            Some(&TabKind::Browser {
                browser_id: None,
                url: Some("https://example.com/docs".into()),
            })
        );

        let ui_state = serde_json::from_value(serde_json::json!({
            "workspace-layout:layout:v2:project-1": {
                "version": 2,
                "layout": {
                    "focusedPaneId": "leaf-1",
                    "root": {
                        "type": "leaf",
                        "id": "leaf-1",
                        "activeTabId": "tab-1",
                        "tabs": [{
                            "id": "tab-1",
                            "kind": {"type": "cdp-browser", "url": "https://example.com/"},
                            "title": "Example"
                        }]
                    }
                }
            }
        }))
        .unwrap();
        let paths = BTreeMap::from([("project-1".into(), "/repo".into())]);
        let migration = migrate_original_ui_state(&ui_state, &paths, &WorkspaceUiState::default());
        assert_eq!(
            migration.state.layouts["/repo"]
                .active_tab()
                .map(|tab| &tab.kind),
            Some(&TabKind::Browser {
                browser_id: None,
                url: Some("https://example.com/".into()),
            })
        );
    }

    #[test]
    fn recovered_tab_returns_once_the_build_reads_its_kind() {
        let mut state = WorkspaceUiState::default();
        state.layouts.insert(
            "/repo".into(),
            PaneLayout::with_tab(Tab::new(TabKind::Recovery {
                original_type: "automations".into(),
                payload: serde_json::json!({"type": "automations"}),
            })),
        );
        let encoded = PersistedWorkspaceUi::current(state)
            .encode_pretty()
            .expect("encode workspace state");
        let decoded = PersistedWorkspaceUi::decode(
            std::str::from_utf8(&encoded).expect("encoded state is UTF-8"),
        )
        .expect("decode workspace state");
        let tab = decoded.state.layouts["/repo"]
            .active_tab()
            .expect("restored tab");
        assert_eq!(tab.kind, TabKind::Automations);
    }

    #[test]
    fn known_tab_type_with_a_malformed_payload_is_recovered_not_rejected() {
        let mut state = WorkspaceUiState::default();
        state.layouts.insert(
            "/repo".into(),
            PaneLayout::with_tab(Tab::new(TabKind::Overview)),
        );
        let mut document = serde_json::to_value(PersistedWorkspaceUi::current(state))
            .expect("serialize current workspace state");
        document["state"]["layouts"]["/repo"]["root"]["tabs"][0]["kind"] =
            serde_json::json!({"type": "diff"});

        let decoded = PersistedWorkspaceUi::decode(&document.to_string())
            .expect("a malformed tab must not discard the whole layout");
        let tab = decoded.state.layouts["/repo"]
            .active_tab()
            .expect("recovery tab remains active");
        let TabKind::Recovery { original_type, .. } = &tab.kind else {
            panic!("malformed kind was not recovered");
        };
        assert_eq!(original_type, "diff");
    }

    #[test]
    fn unknown_tab_kind_becomes_a_visible_lossless_recovery_tab() {
        let mut state = WorkspaceUiState::default();
        state.layouts.insert(
            "/repo".into(),
            PaneLayout::with_tab(Tab::new(TabKind::Overview)),
        );
        let mut document = serde_json::to_value(PersistedWorkspaceUi::current(state))
            .expect("serialize current workspace state");
        document["state"]["layouts"]["/repo"]["root"]["tabs"][0]["kind"] =
            serde_json::json!({"type": "future-canvas", "document_id": "canvas-7"});
        document["state"]["layouts"]["/repo"]["root"]["tabs"][0]["title"] =
            Value::from("Future canvas");

        let decoded = PersistedWorkspaceUi::decode(&document.to_string())
            .expect("decode unknown tab through recovery");
        let tab = decoded.state.layouts["/repo"]
            .active_tab()
            .expect("recovery tab remains active");
        assert_eq!(tab.title, "Future canvas");
        let TabKind::Recovery {
            original_type,
            payload,
        } = &tab.kind
        else {
            panic!("unknown kind was not recovered");
        };
        assert_eq!(original_type, "future-canvas");
        assert_eq!(payload["document_id"], "canvas-7");
    }

    #[test]
    fn decode_repairs_invalid_dock_widths() {
        let raw = r#"{
          "version": 2,
          "state": {
            "layouts": {},
            "chrome": {
              "left_dock": {"active_panel":"projects","width":9999.0,"collapsed":false},
              "right_dock": {"active_panel":null,"width":1.0,"collapsed":false}
            }
          }
        }"#;
        let decoded = PersistedWorkspaceUi::decode(raw).expect("decode");
        assert_eq!(decoded.state.chrome.left_dock.width, 600.0);
        assert_eq!(decoded.state.chrome.right_dock.width, 200.0);
        assert_eq!(
            decoded.state.chrome.right_dock.active_panel,
            Some(crate::RightDockPanel::FileTree)
        );
    }

    #[test]
    fn pinned_renderer_layout_and_docks_import_with_id_and_case_conversion() {
        let mut ui_state = serde_json::Map::new();
        ui_state.insert(
            "workspace-layout:layout:v2:project-1".into(),
            serde_json::json!({
                "version": 2,
                "layout": {
                    "focusedPaneId": "leaf_original_right",
                    "root": {
                        "type": "split",
                        "id": "split_original",
                        "direction": "h",
                        "sizes": [35, 65],
                        "children": [
                            {
                                "type": "leaf",
                                "id": "leaf_original_left",
                                "activeTabId": "tab_home",
                                "tabs": [{
                                    "id": "tab_home",
                                    "kind": {"type": "overview"},
                                    "title": "Home",
                                    "pinned": true
                                }]
                            },
                            {
                                "type": "leaf",
                                "id": "leaf_original_right",
                                "activeTabId": "tab_file",
                                "tabs": [{
                                    "id": "tab_file",
                                    "kind": {"type": "file", "path": "docs/資料.md"},
                                    "title": "資料.md",
                                    "iconName": "file-text",
                                    "dirty": true
                                }]
                            }
                        ]
                    }
                }
            }),
        );
        ui_state.insert(
            "workspace-layout:dock:v1".into(),
            serde_json::json!({
                "version": 1,
                "dock": {"activePanel": "projects", "width": 333.6, "collapsed": false}
            }),
        );
        ui_state.insert(
            "workspace-layout:right-dock:v1".into(),
            serde_json::json!({
                "version": 1,
                "dock": {"activePanel": "source-control", "width": 410, "collapsed": false}
            }),
        );
        let paths = BTreeMap::from([("project-1".into(), "/repo/資料".into())]);

        let migration = migrate_original_ui_state(&ui_state, &paths, &WorkspaceUiState::default());

        assert!(migration.changed());
        assert!(migration.warnings.is_empty(), "{:?}", migration.warnings);
        assert_eq!(migration.migrated_layouts, 1);
        let layout = &migration.state.layouts["/repo/資料"];
        assert_eq!(layout.pane_count(), 2);
        assert!(matches!(
            layout.active_tab().map(|tab| &tab.kind),
            Some(TabKind::File { path, .. }) if path == "docs/資料.md"
        ));
        assert_eq!(migration.state.chrome.left_dock.width, 334.0);
        assert_eq!(migration.state.chrome.right_dock.width, 410.0);
        assert_eq!(
            migration.state.chrome.right_dock.active_panel,
            Some(RightDockPanel::SourceControl)
        );

        let repeated = migrate_original_ui_state(&ui_state, &paths, &migration.state);
        assert!(!repeated.changed());
        assert_eq!(repeated.state, migration.state);
    }

    #[test]
    fn unknown_or_malformed_original_tab_is_preserved_as_recovery_payload() {
        let mut ui_state = serde_json::Map::new();
        ui_state.insert(
            "workspace-layout:layout:v2:project-1".into(),
            serde_json::json!({
                "version": 2,
                "layout": {
                    "focusedPaneId": "leaf_1",
                    "root": {
                        "type": "leaf",
                        "id": "leaf_1",
                        "activeTabId": "tab_1",
                        "tabs": [{
                            "id": "tab_1",
                            "kind": {"type": "future-canvas", "canvasId": "canvas-7"},
                            "title": "Future canvas"
                        }]
                    }
                }
            }),
        );
        let paths = BTreeMap::from([("project-1".into(), "/repo".into())]);
        let migration = migrate_original_ui_state(&ui_state, &paths, &WorkspaceUiState::default());
        let tab = migration.state.layouts["/repo"].active_tab().unwrap();
        let TabKind::Recovery {
            original_type,
            payload,
        } = &tab.kind
        else {
            panic!("unknown original tab was discarded");
        };
        assert_eq!(original_type, "future-canvas");
        assert_eq!(payload["canvasId"], "canvas-7");
    }
}
