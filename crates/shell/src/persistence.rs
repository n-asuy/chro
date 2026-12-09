//! The versioned workspace UI document (every project's pane layout and the
//! shared chrome) in the host's storage under [`WORKSPACE_UI_KEY`].
//!
//! The host hands the stored document to the first window it opens. Every
//! window of the process then shares one writer over a [`StoredDocument`].

use std::rc::Rc;

use gpui::{App, ForegroundExecutor, Global};
use ui_core::host::{HostError, Storage, StorageWrite, StoredValue};
use workspace::{PersistedWorkspaceUi, WorkspaceUiState};

use crate::stored_document::StoredDocument;

/// Storage key of the workspace UI document.
pub const WORKSPACE_UI_KEY: &str = "workspace-ui/v1";
/// Where an unreadable document is kept before a safe layout replaces it.
pub const WORKSPACE_UI_RECOVERY_KEY: &str = "workspace-ui-recovery/v1";

pub struct WorkspaceUiLoad {
    pub state: WorkspaceUiState,
    pub recovery_notice: Option<String>,
    /// Only a genuinely absent native document may import the original
    /// renderer's backend UI-state. A corrupt native document is kept and
    /// surfaced instead of being silently replaced from another source.
    pub can_import_original_ui_state: bool,
    revision: Option<String>,
    unreadable: Option<Vec<u8>>,
}

/// The document `stored` holds: the state it restores, or a safe default
/// with a notice when it cannot be read.
pub fn load_workspace_ui(stored: Option<StoredValue>) -> WorkspaceUiLoad {
    let Some(stored) = stored else {
        return WorkspaceUiLoad {
            state: WorkspaceUiState::default(),
            recovery_notice: None,
            can_import_original_ui_state: true,
            revision: None,
            unreadable: None,
        };
    };
    let decoded = std::str::from_utf8(&stored.bytes)
        .map_err(|error| error.to_string())
        .and_then(|raw| PersistedWorkspaceUi::decode(raw).map_err(|error| error.to_string()));
    match decoded {
        Ok(persisted) => WorkspaceUiLoad {
            state: persisted.state,
            recovery_notice: None,
            can_import_original_ui_state: false,
            revision: Some(stored.revision),
            unreadable: None,
        },
        Err(error) => {
            tracing::warn!(%error, "workspace UI restore failed; using repaired defaults");
            WorkspaceUiLoad {
                state: WorkspaceUiState::default(),
                recovery_notice: Some(
                    "Workspace layout was invalid; a safe layout was restored and the invalid one was kept."
                        .into(),
                ),
                can_import_original_ui_state: false,
                revision: Some(stored.revision),
                unreadable: Some(stored.bytes),
            }
        }
    }
}

enum WorkspaceUiMutation {
    Project {
        key: String,
        layout: workspace::PaneLayout,
        chrome: workspace::WorkspaceChromeState,
    },
    ImportMissing(WorkspaceUiState),
}

fn apply_workspace_mutation(state: &mut WorkspaceUiState, mutation: WorkspaceUiMutation) {
    match mutation {
        WorkspaceUiMutation::Project {
            key,
            layout,
            chrome,
        } => {
            state.layouts.insert(key, layout);
            state.chrome = chrome;
        }
        WorkspaceUiMutation::ImportMissing(imported) => {
            for (key, layout) in imported.layouts {
                state.layouts.entry(key).or_insert(layout);
            }
            if state.chrome == workspace::WorkspaceChromeState::default() {
                state.chrome = imported.chrome;
            }
        }
    }
}

fn encode(state: &WorkspaceUiState) -> Result<Vec<u8>, String> {
    PersistedWorkspaceUi::current(state.clone())
        .encode_pretty()
        .map_err(|error| error.to_string())
}

/// The process's writer of the workspace UI document. Clones share it.
#[derive(Clone)]
pub struct WorkspaceUiWriter(StoredDocument<WorkspaceUiState>);

struct SharedWriter(WorkspaceUiWriter);

impl Global for SharedWriter {}

impl WorkspaceUiWriter {
    /// The writer every window shares. The first window's `load` seeds it,
    /// and an unreadable document it found is kept under the recovery key.
    pub fn shared(storage: Rc<dyn Storage>, load: &WorkspaceUiLoad, cx: &mut App) -> Self {
        if let Some(shared) = cx.try_global::<SharedWriter>() {
            return shared.0.clone();
        }
        let writer = Self::new(storage, load, cx.foreground_executor().clone());
        cx.set_global(SharedWriter(writer.clone()));
        writer
    }

    fn new(storage: Rc<dyn Storage>, load: &WorkspaceUiLoad, executor: ForegroundExecutor) -> Self {
        if let Some(bytes) = load.unreadable.clone() {
            let storage = storage.clone();
            executor
                .spawn(async move {
                    if let Err(error) = keep_unreadable(&*storage, bytes).await {
                        tracing::warn!(%error, "failed to keep the invalid workspace UI state");
                    }
                })
                .detach();
        }
        Self(StoredDocument::new(
            storage,
            WORKSPACE_UI_KEY,
            load.state.clone(),
            load.revision.clone(),
            encode,
            executor,
        ))
    }

    pub fn save_project(
        &self,
        key: String,
        layout: workspace::PaneLayout,
        chrome: workspace::WorkspaceChromeState,
    ) {
        self.0.update(|state| {
            apply_workspace_mutation(
                state,
                WorkspaceUiMutation::Project {
                    key,
                    layout,
                    chrome,
                },
            )
        });
    }

    pub fn import_missing(&self, imported: WorkspaceUiState) {
        self.0.update(|state| {
            apply_workspace_mutation(state, WorkspaceUiMutation::ImportMissing(imported))
        });
    }
}

async fn keep_unreadable(storage: &dyn Storage, bytes: Vec<u8>) -> Result<String, HostError> {
    let expected_revision = storage
        .load(WORKSPACE_UI_RECOVERY_KEY.into())
        .await?
        .map(|kept| kept.revision);
    storage
        .compare_and_swap(StorageWrite {
            key: WORKSPACE_UI_RECOVERY_KEY.into(),
            expected_revision,
            bytes,
        })
        .await
}

#[cfg(test)]
mod tests {
    use workspace::{RightDockPanel, Tab, TabKind};

    use super::*;
    use crate::stored_document::testing::MemoryStorage;

    fn sample_state() -> WorkspaceUiState {
        let mut state = WorkspaceUiState::default();
        state.layouts.insert(
            "/project-alpha".into(),
            workspace::PaneLayout::with_tab(Tab::new(TabKind::Overview)),
        );
        state.layouts.insert(
            "/project-beta".into(),
            workspace::PaneLayout::with_tab(Tab::new(TabKind::Settings)),
        );
        state.chrome.left_dock.set_width(412.0);
        state.chrome.left_dock.set_collapsed(true);
        state.chrome.right_dock.set_width(504.0);
        state
            .chrome
            .right_dock
            .set_active_panel(Some(RightDockPanel::SourceControl));
        state
    }

    #[gpui::test]
    fn the_document_round_trips_every_project_and_global_key_across_restarts(
        cx: &mut gpui::TestAppContext,
    ) {
        let storage = Rc::new(MemoryStorage::default());
        let first = load_workspace_ui(None);
        assert!(first.can_import_original_ui_state);
        let writer =
            WorkspaceUiWriter::new(storage.clone(), &first, cx.foreground_executor().clone());
        let state = sample_state();
        writer.import_missing(state.clone());
        cx.run_until_parked();
        let restored = load_workspace_ui(storage.get(WORKSPACE_UI_KEY));
        assert_eq!(restored.state, state);

        // The next generation, as a restarted process writes it.
        let writer =
            WorkspaceUiWriter::new(storage.clone(), &restored, cx.foreground_executor().clone());
        writer.save_project(
            "/project-gamma".into(),
            workspace::PaneLayout::with_tab(Tab::new(TabKind::Skills)),
            workspace::WorkspaceChromeState::default(),
        );
        cx.run_until_parked();
        let replacement = load_workspace_ui(storage.get(WORKSPACE_UI_KEY)).state;
        assert!(replacement.layouts.contains_key("/project-gamma"));
        assert!(replacement.layouts.contains_key("/project-alpha"));
        assert_eq!(
            replacement.chrome,
            workspace::WorkspaceChromeState::default(),
            "a restart observes exactly the newest complete generation"
        );
    }

    #[gpui::test]
    fn a_corrupt_document_is_kept_and_reported_and_a_safe_layout_restored(
        cx: &mut gpui::TestAppContext,
    ) {
        let storage = Rc::new(MemoryStorage::default());
        let loaded = load_workspace_ui(Some(StoredValue {
            bytes: b"{ broken workspace".to_vec(),
            revision: "r0".into(),
        }));
        assert_eq!(loaded.state, WorkspaceUiState::default());
        assert!(!loaded.can_import_original_ui_state);
        assert!(loaded
            .recovery_notice
            .as_deref()
            .is_some_and(|notice| notice.contains("kept")));
        let _writer =
            WorkspaceUiWriter::new(storage.clone(), &loaded, cx.foreground_executor().clone());
        cx.run_until_parked();
        assert_eq!(
            storage
                .get(WORKSPACE_UI_RECOVERY_KEY)
                .map(|kept| kept.bytes),
            Some(b"{ broken workspace".to_vec())
        );
    }

    #[test]
    fn project_mutations_merge_stale_windows_instead_of_replacing_the_document() {
        let mut state = WorkspaceUiState::default();
        let alpha = workspace::PaneLayout::with_tab(Tab::new(TabKind::Overview));
        let beta = workspace::PaneLayout::with_tab(Tab::new(TabKind::Settings));

        apply_workspace_mutation(
            &mut state,
            WorkspaceUiMutation::Project {
                key: "/project-alpha".into(),
                layout: alpha.clone(),
                chrome: workspace::WorkspaceChromeState::default(),
            },
        );
        apply_workspace_mutation(
            &mut state,
            WorkspaceUiMutation::Project {
                key: "/project-beta".into(),
                layout: beta.clone(),
                chrome: workspace::WorkspaceChromeState::default(),
            },
        );

        assert_eq!(state.layouts.get("/project-alpha"), Some(&alpha));
        assert_eq!(state.layouts.get("/project-beta"), Some(&beta));
    }

    #[test]
    fn original_import_only_fills_missing_projects() {
        let current = workspace::PaneLayout::with_tab(Tab::new(TabKind::Overview));
        let stale = workspace::PaneLayout::with_tab(Tab::new(TabKind::Settings));
        let imported = workspace::PaneLayout::with_tab(Tab::new(TabKind::Skills));
        let mut state = WorkspaceUiState::default();
        state.layouts.insert("/current".into(), current.clone());
        let mut import = WorkspaceUiState::default();
        import.layouts.insert("/current".into(), stale);
        import.layouts.insert("/imported".into(), imported.clone());

        apply_workspace_mutation(&mut state, WorkspaceUiMutation::ImportMissing(import));

        assert_eq!(state.layouts.get("/current"), Some(&current));
        assert_eq!(state.layouts.get("/imported"), Some(&imported));
    }
}
