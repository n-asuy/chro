use std::collections::{HashMap, HashSet};

use backend_protocol::{
    CbaseDocument, CbasePersistResponse, ExecutorProfileId, ProjectId, TaskId, WorkspaceScope,
};
use serde_json::Value;
use uuid::Uuid;

use crate::files_state::{
    FileDocumentState, FileResourceKey, ProjectSearchState, SearchSort, WorkspaceTree,
    WorkspaceTreeState,
};
use crate::search_suggestions::FolderSuggestions;

use super::api_ui::resolve_write_flushes;
use super::{
    CbaseInvalidation, CbasePersistLoadRequest, CbasePersistResult, CbasePropertyMutationRequest,
    CbasePropertyMutationResult, CbaseQueryLoadRequest, CbaseQueryResult, CdpBrowserCommand,
    CdpBrowserConnectionState, CdpBrowserFrame, CdpBrowserSpec, CdpBrowserStatus,
    EditorLinkSearchRequest, EditorLinkSearchResult, FileDocumentRequest, FileSearchRequest,
    FolderSuggestionRequest, OpenDocumentInvalidation, SharedApiState, WorkspaceFileOperation,
    WorkspaceFileOperationProgress, WorkspaceFileOperationRequest, WorkspaceFileOperationResult,
    WorkspaceTreeRequest,
};

impl SharedApiState {
    /// Resolve the owning project even when a restored file tab is the first
    /// surface to need its run. Never substitute the currently selected project.
    pub fn workspace_project_id(&self, scope: WorkspaceScope) -> Option<ProjectId> {
        match scope {
            WorkspaceScope::Project(project) => Some(project),
            WorkspaceScope::Run(run_id) => {
                let mut inner = self.inner.lock().unwrap();
                let project = inner
                    .conversation
                    .task_runs
                    .values()
                    .flat_map(|state| state.runs.iter())
                    .find(|run| run.id == run_id)
                    .and_then(|run| inner.core.tasks.iter().find(|task| task.id == run.task_id))
                    .map(|task| task.project_id);
                if project.is_none() {
                    inner.conversation.pending_run_lookups.insert(run_id);
                }
                project
            }
        }
    }

    pub fn sync_cdp_browser_sessions(&self, desired: HashMap<Uuid, CdpBrowserSpec>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.workspace.cdp_browser_desired == desired {
            return;
        }
        inner
            .workspace
            .cdp_browser_statuses
            .retain(|tab_id, _| desired.contains_key(tab_id));
        inner
            .workspace
            .cdp_browser_frames
            .retain(|tab_id, _| desired.contains_key(tab_id));
        for (tab_id, spec) in &desired {
            let needs_reset = inner
                .workspace
                .cdp_browser_desired
                .get(tab_id)
                .is_none_or(|previous| previous != spec);
            if needs_reset {
                inner
                    .workspace
                    .cdp_browser_statuses
                    .insert(*tab_id, CdpBrowserStatus::new(spec));
            }
        }
        inner.workspace.cdp_browser_desired = desired;
        inner.workspace.cdp_browser_desired_changed = true;
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_cdp_browser_command(
        &self,
        tab_id: Uuid,
        command: backend_protocol::BrowserInboundFrame,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if !inner.workspace.cdp_browser_desired.contains_key(&tab_id) {
            return;
        }
        inner
            .workspace
            .pending_cdp_browser_commands
            .push(CdpBrowserCommand { tab_id, command });
    }

    pub fn take_cdp_browser_desired_change(&self) -> Option<HashMap<Uuid, CdpBrowserSpec>> {
        let mut inner = self.inner.lock().unwrap();
        inner.workspace.cdp_browser_desired_changed.then(|| {
            inner.workspace.cdp_browser_desired_changed = false;
            inner.workspace.cdp_browser_desired.clone()
        })
    }

    pub fn drain_cdp_browser_commands(&self) -> Vec<CdpBrowserCommand> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .workspace
                .pending_cdp_browser_commands,
        )
    }

    pub fn publish_cdp_browser_event(
        &self,
        tab_id: Uuid,
        event: backend_protocol::BrowserStreamEvent,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if !inner.workspace.cdp_browser_desired.contains_key(&tab_id) {
            return;
        }
        match event {
            backend_protocol::BrowserStreamEvent::Connecting => {
                if let Some(status) = inner.workspace.cdp_browser_statuses.get_mut(&tab_id) {
                    status.state = CdpBrowserConnectionState::Connecting;
                    status.error = None;
                }
            }
            backend_protocol::BrowserStreamEvent::Connected { .. } => {
                if let Some(status) = inner.workspace.cdp_browser_statuses.get_mut(&tab_id) {
                    status.state = CdpBrowserConnectionState::Open;
                    status.error = None;
                }
            }
            backend_protocol::BrowserStreamEvent::Frame { data, metadata } => {
                inner.workspace.cdp_browser_frames.insert(
                    tab_id,
                    CdpBrowserFrame {
                        tab_id,
                        data,
                        metadata,
                    },
                );
            }
            backend_protocol::BrowserStreamEvent::State(page) => {
                if let Some(status) = inner.workspace.cdp_browser_statuses.get_mut(&tab_id) {
                    status.page = Some(page);
                }
            }
            backend_protocol::BrowserStreamEvent::Tabs(tabs) => {
                if let Some(status) = inner.workspace.cdp_browser_statuses.get_mut(&tab_id) {
                    status.tabs = tabs;
                }
            }
            backend_protocol::BrowserStreamEvent::Error(error) => {
                if let Some(status) = inner.workspace.cdp_browser_statuses.get_mut(&tab_id) {
                    status.state = CdpBrowserConnectionState::Error;
                    status.error = Some(error);
                }
            }
            backend_protocol::BrowserStreamEvent::Disconnected(error) => {
                if let Some(status) = inner.workspace.cdp_browser_statuses.get_mut(&tab_id) {
                    status.state = CdpBrowserConnectionState::Closed;
                    status.error = Some(error);
                }
            }
        }
        self.bump_ui_revision(&mut inner);
    }

    /// Request the root listing or one directory page. Exact duplicates
    /// coalesce; a root refresh advances the generation so an older child
    /// response from the previous checkout can never hydrate the new tree.
    ///
    /// Only `force` (the refresh and retry buttons) restarts work that is
    /// already running or already finished. A passive request cannot, because
    /// advancing the generation discards the response still in flight: the UI
    /// feed ticks far faster than a listing completes, so a tree that kept
    /// restarting would never settle and the panel would alternate between its
    /// loading and failed states.
    pub fn request_workspace_tree(
        &self,
        scope: WorkspaceScope,
        relative_path: Option<String>,
        force: bool,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let relative_path = relative_path
            .map(|path| {
                let attached = inner
                    .workspace
                    .attached_workspace_roots
                    .get(&scope)
                    .into_iter()
                    .flatten()
                    .any(|root| std::path::Path::new(&path).starts_with(&root.absolute_path));
                if attached {
                    if path == "/" {
                        path
                    } else {
                        path.trim_end_matches('/').replace('\\', "/")
                    }
                } else {
                    path.trim_matches('/').replace('\\', "/")
                }
            })
            .filter(|path| !path.is_empty());
        let key = (scope, relative_path.clone());
        if inner
            .workspace
            .pending_workspace_tree_loads
            .contains_key(&key)
        {
            return false;
        }

        let generation = if relative_path.is_none() {
            let already_ready = matches!(
                inner.workspace.workspace_trees.get(&scope),
                Some(WorkspaceTreeState::Ready(_))
            );
            if !force {
                match inner.workspace.workspace_trees.get(&scope) {
                    Some(WorkspaceTreeState::Ready(_)) => {
                        // Hand the cached tree back to a shell that may not
                        // hold it yet instead of listing the workspace again.
                        inner.workspace.dirty_workspace_trees.insert(scope);
                        self.bump_ui_revision(&mut inner);
                        return false;
                    }
                    Some(WorkspaceTreeState::Loading | WorkspaceTreeState::Failed(_)) => {
                        return false;
                    }
                    None | Some(WorkspaceTreeState::NotLoaded) => {}
                }
            }
            let generation = {
                let generation = inner
                    .workspace
                    .workspace_tree_generations
                    .entry(scope)
                    .and_modify(|value| *value = value.wrapping_add(1))
                    .or_insert(1);
                *generation
            };
            if !already_ready {
                inner
                    .workspace
                    .workspace_trees
                    .insert(scope, WorkspaceTreeState::Loading);
            }
            generation
        } else {
            let generation = inner
                .workspace
                .workspace_tree_generations
                .get(&scope)
                .copied()
                .unwrap_or(0);
            let Some(WorkspaceTreeState::Ready(tree)) =
                inner.workspace.workspace_trees.get_mut(&scope)
            else {
                return false;
            };
            let path = relative_path.as_deref().expect("directory path is present");
            let Some(node) = tree.node(path) else {
                return false;
            };
            if (node.hydrated || node.loading) && !force {
                return false;
            }
            tree.mark_loading(path);
            generation
        };

        inner
            .workspace
            .pending_workspace_tree_loads
            .insert(key, generation);
        inner.workspace.dirty_workspace_trees.insert(scope);
        self.bump_ui_revision(&mut inner);
        true
    }

    pub fn sync_attached_workspace_roots(
        &self,
        scope: WorkspaceScope,
        roots: Vec<crate::files_state::AttachedWorkspaceRoot>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if inner.workspace.attached_workspace_roots.get(&scope) == Some(&roots) {
            return;
        }
        if let Some(WorkspaceTreeState::Ready(tree)) =
            inner.workspace.workspace_trees.get_mut(&scope)
        {
            tree.set_attached_roots(&roots);
            inner.workspace.dirty_workspace_trees.insert(scope);
        }
        inner
            .workspace
            .attached_workspace_roots
            .insert(scope, roots);
        self.bump_ui_revision(&mut inner);
    }

    pub fn attached_workspace_subscriptions(&self) -> HashSet<(WorkspaceScope, String)> {
        let inner = self.inner.lock().unwrap();
        inner
            .workspace
            .attached_workspace_roots
            .iter()
            .filter(|(scope, _)| {
                Some(**scope) == inner.workspace.workspace_tree_subscription
                    || inner.workspace.open_document_subscriptions.contains(*scope)
            })
            .flat_map(|(scope, roots)| {
                roots
                    .iter()
                    .map(move |root| (*scope, root.absolute_path.clone()))
            })
            .collect()
    }

    pub fn sync_workspace_tree_subscription(&self, scope: Option<WorkspaceScope>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.workspace.workspace_tree_subscription != scope {
            inner.workspace.workspace_tree_subscription = scope;
            inner.workspace.workspace_tree_subscription_changed = true;
        }
    }

    pub fn take_workspace_tree_subscription_change(&self) -> Option<Option<WorkspaceScope>> {
        let mut inner = self.inner.lock().unwrap();
        if !std::mem::take(&mut inner.workspace.workspace_tree_subscription_changed) {
            return None;
        }
        Some(inner.workspace.workspace_tree_subscription)
    }

    pub fn refresh_workspace_tree_paths(&self, scope: WorkspaceScope, paths: Option<Vec<String>>) {
        let parents = paths.map(|paths| {
            paths
                .iter()
                .map(|path| {
                    crate::files_state::parent_relative_path(path.trim_start_matches('/'))
                        .to_string()
                })
                .collect::<HashSet<_>>()
        });
        if parents.as_ref().is_none_or(|parents| parents.contains("")) {
            self.request_workspace_tree(scope, None, true);
        } else if let Some(parents) = parents {
            for parent in parents {
                self.request_workspace_tree(scope, Some(parent), true);
            }
        }
    }

    pub fn drain_workspace_tree_loads(&self) -> Vec<WorkspaceTreeRequest> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .workspace
                .pending_workspace_tree_loads,
        )
        .into_iter()
        .map(
            |((scope, relative_path), generation)| WorkspaceTreeRequest {
                scope,
                relative_path,
                generation,
            },
        )
        .collect()
    }

    pub fn publish_workspace_tree(
        &self,
        request: WorkspaceTreeRequest,
        result: Result<Vec<backend_protocol::ProjectEntry>, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .workspace
            .workspace_tree_generations
            .get(&request.scope)
            .copied()
            != Some(request.generation)
        {
            return;
        }
        let attached_roots = inner
            .workspace
            .attached_workspace_roots
            .get(&request.scope)
            .cloned()
            .unwrap_or_default();
        match (request.relative_path.as_deref(), result) {
            (None, Ok(entries)) => {
                if let Some(WorkspaceTreeState::Ready(tree)) =
                    inner.workspace.workspace_trees.get_mut(&request.scope)
                {
                    tree.refresh_roots(entries);
                } else {
                    inner.workspace.workspace_trees.insert(
                        request.scope,
                        WorkspaceTreeState::Ready(WorkspaceTree::new(request.scope, entries)),
                    );
                }
                if let Some(WorkspaceTreeState::Ready(tree)) =
                    inner.workspace.workspace_trees.get_mut(&request.scope)
                {
                    tree.set_attached_roots(&attached_roots);
                }
            }
            (None, Err(error)) => {
                if !matches!(
                    inner.workspace.workspace_trees.get(&request.scope),
                    Some(WorkspaceTreeState::Ready(_))
                ) {
                    inner
                        .workspace
                        .workspace_trees
                        .insert(request.scope, WorkspaceTreeState::Failed(error));
                }
            }
            (Some(path), Ok(entries)) => {
                if let Some(WorkspaceTreeState::Ready(tree)) =
                    inner.workspace.workspace_trees.get_mut(&request.scope)
                {
                    tree.hydrate(path, entries);
                }
            }
            (Some(path), Err(error)) => {
                if let Some(WorkspaceTreeState::Ready(tree)) =
                    inner.workspace.workspace_trees.get_mut(&request.scope)
                {
                    tree.fail_hydration(path, error);
                }
            }
        }
        inner.workspace.dirty_workspace_trees.insert(request.scope);
        self.bump_ui_revision(&mut inner);
    }

    /// Read one open document. Like [`Self::request_workspace_tree`], only
    /// `force` (the retry button and the invalidation paths) restarts a read
    /// that is already running or already finished.
    pub fn request_file_document(&self, resource: FileResourceKey, force: bool) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .workspace
            .pending_file_document_loads
            .contains_key(&resource)
        {
            return false;
        }
        if !force {
            match inner.workspace.file_documents.get(&resource) {
                Some(FileDocumentState::Ready(_)) => {
                    // Hand the cached document back to a shell that may not
                    // hold it yet instead of reading the file again.
                    inner.workspace.dirty_file_documents.insert(resource);
                    self.bump_ui_revision(&mut inner);
                    return false;
                }
                Some(FileDocumentState::Loading | FileDocumentState::Failed(_)) => return false,
                None => {}
            }
        }
        let generation = inner
            .workspace
            .file_document_generations
            .entry(resource.clone())
            .and_modify(|value| *value = value.wrapping_add(1))
            .or_insert(1)
            .to_owned();
        inner
            .workspace
            .file_documents
            .insert(resource.clone(), FileDocumentState::Loading);
        inner
            .workspace
            .dirty_file_documents
            .insert(resource.clone());
        inner
            .workspace
            .pending_file_document_loads
            .insert(resource, (generation, false));
        self.bump_ui_revision(&mut inner);
        true
    }

    /// Re-read an open document behind the scenes: the view keeps showing what
    /// it has until the new text arrives.
    pub fn refresh_file_document(&self, resource: FileResourceKey) {
        let mut inner = self.inner.lock().unwrap();
        let workspace = &mut inner.workspace;
        if workspace
            .pending_file_document_loads
            .contains_key(&resource)
        {
            return;
        }
        let generation = workspace
            .file_document_generations
            .entry(resource.clone())
            .and_modify(|value| *value = value.wrapping_add(1))
            .or_insert(1)
            .to_owned();
        workspace
            .pending_file_document_loads
            .insert(resource, (generation, true));
        self.bump_ui_revision(&mut inner);
    }

    /// A read already on its way predates the write that is about to start and
    /// must not come back as an external change.
    pub fn discard_file_document_reads(&self, resource: &FileResourceKey) {
        let mut inner = self.inner.lock().unwrap();
        let workspace = &mut inner.workspace;
        workspace.pending_file_document_loads.remove(resource);
        if let Some(generation) = workspace.file_document_generations.get_mut(resource) {
            *generation = generation.wrapping_add(1);
        }
    }

    pub fn drain_file_document_loads(&self) -> Vec<FileDocumentRequest> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .workspace
                .pending_file_document_loads,
        )
        .into_iter()
        .map(|(resource, (generation, refresh))| FileDocumentRequest {
            resource,
            generation,
            refresh,
        })
        .collect()
    }

    pub fn publish_file_document(
        &self,
        request: FileDocumentRequest,
        result: Result<backend_protocol::ProjectFile, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .workspace
            .file_document_generations
            .get(&request.resource)
            .copied()
            != Some(request.generation)
        {
            return;
        }
        // The file may have been deleted or renamed; the next event or a
        // reopen reconciles it.
        if request.refresh
            && result.is_err()
            && matches!(
                inner.workspace.file_documents.get(&request.resource),
                Some(FileDocumentState::Ready(_))
            )
        {
            return;
        }
        inner.workspace.file_documents.insert(
            request.resource.clone(),
            match result {
                Ok(file) => FileDocumentState::Ready(file),
                Err(error) => FileDocumentState::Failed(error),
            },
        );
        inner
            .workspace
            .dirty_file_documents
            .insert(request.resource);
        self.bump_ui_revision(&mut inner);
    }

    /// Coalesce queries that have not reached the runtime tick yet. Queries
    /// already in flight are harmless because the shell rejects stale
    /// generations before they can move rows.
    pub fn request_cbase_query(&self, request: CbaseQueryLoadRequest) {
        self.inner
            .lock()
            .unwrap()
            .workspace
            .pending_cbase_queries
            .insert(request.resource.clone(), request);
    }

    pub fn drain_cbase_queries(&self) -> Vec<CbaseQueryLoadRequest> {
        self.inner
            .lock()
            .unwrap()
            .workspace
            .pending_cbase_queries
            .drain()
            .map(|(_, request)| request)
            .collect()
    }

    pub fn publish_cbase_query(
        &self,
        request: CbaseQueryLoadRequest,
        result: Result<CbaseDocument, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .workspace
            .cbase_query_results
            .push(CbaseQueryResult { request, result });
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_cbase_persist(&self, request: CbasePersistLoadRequest) {
        self.inner
            .lock()
            .unwrap()
            .workspace
            .pending_cbase_persists
            .insert(request.resource.clone(), request);
    }

    pub fn drain_cbase_persists(&self) -> Vec<CbasePersistLoadRequest> {
        self.inner
            .lock()
            .unwrap()
            .workspace
            .pending_cbase_persists
            .drain()
            .map(|(_, request)| request)
            .collect()
    }

    pub fn publish_cbase_persist(
        &self,
        request: CbasePersistLoadRequest,
        result: Result<CbasePersistResponse, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .workspace
            .cbase_persist_results
            .push(CbasePersistResult { request, result });
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_cbase_property_mutation(
        &self,
        resource: FileResourceKey,
        project_id: ProjectId,
        file_path: String,
        key: String,
        value: Value,
    ) -> Uuid {
        let id = Uuid::new_v4();
        self.inner
            .lock()
            .unwrap()
            .workspace
            .pending_cbase_property_mutations
            .push(CbasePropertyMutationRequest {
                id,
                resource,
                project_id,
                file_path,
                key,
                value,
            });
        id
    }

    pub fn drain_cbase_property_mutations(&self) -> Vec<CbasePropertyMutationRequest> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .workspace
                .pending_cbase_property_mutations,
        )
    }

    pub fn publish_cbase_property_mutation(
        &self,
        request: CbasePropertyMutationRequest,
        result: Result<(), String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .workspace
            .cbase_property_mutation_results
            .push(CbasePropertyMutationResult { request, result });
        self.bump_ui_revision(&mut inner);
    }

    pub fn sync_cbase_subscriptions(&self, subscriptions: HashSet<ProjectId>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.workspace.cbase_subscriptions == subscriptions {
            return;
        }
        inner.workspace.cbase_subscriptions = subscriptions;
        inner.workspace.cbase_subscriptions_changed = true;
    }

    pub fn take_cbase_subscription_change(&self) -> Option<HashSet<ProjectId>> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.workspace.cbase_subscriptions_changed {
            return None;
        }
        inner.workspace.cbase_subscriptions_changed = false;
        Some(inner.workspace.cbase_subscriptions.clone())
    }

    pub fn sync_open_document_subscriptions(&self, subscriptions: HashSet<WorkspaceScope>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.workspace.open_document_subscriptions == subscriptions {
            return;
        }
        inner.workspace.open_document_subscriptions = subscriptions;
        inner.workspace.open_document_subscriptions_changed = true;
    }

    pub fn take_open_document_subscription_change(&self) -> Option<HashSet<WorkspaceScope>> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.workspace.open_document_subscriptions_changed {
            return None;
        }
        inner.workspace.open_document_subscriptions_changed = false;
        Some(inner.workspace.open_document_subscriptions.clone())
    }

    pub fn publish_open_document_invalidation(&self, invalidation: OpenDocumentInvalidation) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .workspace
            .open_document_invalidations
            .push(invalidation);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_cbase_invalidation(&self, invalidation: CbaseInvalidation) {
        let mut inner = self.inner.lock().unwrap();
        inner.workspace.cbase_invalidations.push(invalidation);
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_project_search(
        &self,
        project_id: ProjectId,
        query: String,
        match_case: bool,
        sort: SearchSort,
    ) -> u64 {
        let query = query.trim().to_string();
        let mut inner = self.inner.lock().unwrap();
        let generation = inner
            .workspace
            .project_search_generations
            .entry(project_id)
            .and_modify(|value| *value = value.wrapping_add(1))
            .or_insert(1)
            .to_owned();
        if query.is_empty() {
            inner.workspace.pending_project_searches.remove(&project_id);
            inner
                .workspace
                .project_searches
                .insert(project_id, ProjectSearchState::Idle);
        } else {
            let request = FileSearchRequest {
                project_id,
                query: query.clone(),
                match_case,
                sort,
                generation,
            };
            inner
                .workspace
                .pending_project_searches
                .insert(project_id, request);
            inner.workspace.project_searches.insert(
                project_id,
                ProjectSearchState::Loading { generation, query },
            );
        }
        self.bump_ui_revision(&mut inner);
        generation
    }

    pub fn drain_project_searches(&self) -> Vec<FileSearchRequest> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .workspace
                .pending_project_searches,
        )
        .into_values()
        .collect()
    }

    pub fn publish_project_search(
        &self,
        request: FileSearchRequest,
        result: Result<backend_protocol::ProjectSearchResponse, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .workspace
            .project_search_generations
            .get(&request.project_id)
            .copied()
            != Some(request.generation)
        {
            return;
        }
        inner.workspace.project_searches.insert(
            request.project_id,
            match result {
                Ok(response) => ProjectSearchState::Ready {
                    generation: request.generation,
                    query: request.query,
                    response,
                },
                Err(error) => ProjectSearchState::Failed {
                    generation: request.generation,
                    query: request.query,
                    error,
                },
            },
        );
        self.bump_ui_revision(&mut inner);
    }

    /// Ask for the folders matching a `path:` operand. The previous answer
    /// stays published until this one lands, so the list does not blink
    /// empty between keystrokes.
    pub fn request_project_folder_suggestions(
        &self,
        project_id: ProjectId,
        partial: String,
    ) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        let generation = inner
            .workspace
            .project_folder_suggestion_generations
            .entry(project_id)
            .and_modify(|value| *value = value.wrapping_add(1))
            .or_insert(1)
            .to_owned();
        inner.workspace.pending_project_folder_suggestions.insert(
            project_id,
            FolderSuggestionRequest {
                project_id,
                partial,
                generation,
            },
        );
        generation
    }

    pub fn drain_project_folder_suggestions(&self) -> Vec<FolderSuggestionRequest> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .workspace
                .pending_project_folder_suggestions,
        )
        .into_values()
        .collect()
    }

    pub fn publish_project_folder_suggestions(
        &self,
        request: FolderSuggestionRequest,
        result: Result<Vec<backend_protocol::ProjectSearchResult>, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .workspace
            .project_folder_suggestion_generations
            .get(&request.project_id)
            .copied()
            != Some(request.generation)
        {
            return;
        }
        let folders = result
            .map(|entries| {
                entries
                    .into_iter()
                    .filter(|entry| !entry.is_file)
                    .map(|entry| entry.path.trim_start_matches('/').to_string())
                    .collect()
            })
            .unwrap_or_default();
        inner.workspace.project_folder_suggestions.insert(
            request.project_id,
            FolderSuggestions {
                partial: request.partial,
                folders,
            },
        );
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_editor_link_search(
        &self,
        resource: FileResourceKey,
        link_path: String,
        query: String,
        create_on_miss: bool,
    ) -> Uuid {
        let id = Uuid::new_v4();
        let mut inner = self.inner.lock().unwrap();
        inner
            .workspace
            .pending_editor_link_searches
            .push(EditorLinkSearchRequest {
                id,
                resource,
                link_path,
                query,
                create_on_miss,
            });
        id
    }

    pub fn drain_editor_link_searches(&self) -> Vec<EditorLinkSearchRequest> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .workspace
                .pending_editor_link_searches,
        )
    }

    pub fn publish_editor_link_search(
        &self,
        request: EditorLinkSearchRequest,
        result: Result<server_contract::ResolveFileResponse, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .workspace
            .editor_link_search_results
            .push(EditorLinkSearchResult { request, result });
        self.bump_ui_revision(&mut inner);
    }

    pub fn request_workspace_file_operation(&self, operation: WorkspaceFileOperation) -> Uuid {
        let id = Uuid::new_v4();
        let mut inner = self.inner.lock().unwrap();
        inner
            .workspace
            .pending_workspace_file_operations
            .push(WorkspaceFileOperationRequest { id, operation });
        inner
            .workspace
            .unsettled_workspace_file_operations
            .insert(id);
        self.bump_ui_revision(&mut inner);
        id
    }

    pub fn drain_workspace_file_operations(&self) -> Vec<WorkspaceFileOperationRequest> {
        std::mem::take(
            &mut self
                .inner
                .lock()
                .unwrap()
                .workspace
                .pending_workspace_file_operations,
        )
    }

    pub fn publish_workspace_file_operation(
        &self,
        request: WorkspaceFileOperationRequest,
        result: Result<Option<String>, String>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .workspace
            .workspace_file_operation_progress
            .remove(&request.id);
        inner
            .workspace
            .unsettled_workspace_file_operations
            .remove(&request.id);
        for flush in &mut inner.ui.write_flushes {
            flush.awaiting.remove(&request.id);
        }
        resolve_write_flushes(&mut inner.ui.write_flushes);
        inner
            .workspace
            .workspace_file_operation_results
            .push(WorkspaceFileOperationResult { request, result });
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_workspace_file_operation_progress(
        &self,
        request_id: Uuid,
        progress: WorkspaceFileOperationProgress,
    ) {
        let mut inner = self.inner.lock().unwrap();
        inner
            .workspace
            .workspace_file_operation_progress
            .insert(request_id, progress);
        self.bump_ui_revision(&mut inner);
    }

    pub fn publish_task_executor_profile(&self, task_id: TaskId, profile: ExecutorProfileId) {
        let mut inner = self.inner.lock().unwrap();
        if inner.integrations.task_executor_profiles.get(&task_id) != Some(&profile) {
            inner
                .integrations
                .task_executor_profiles
                .insert(task_id, profile);
            self.bump_ui_revision(&mut inner);
        }
    }
}
