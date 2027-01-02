//! File tree, editor, preview, and search surfaces.

mod cbase_render;
mod changed_tree;
mod csv_render;
mod documents;
mod editor_protocol;
mod excalidraw;
mod formats;
mod frontmatter_render;
mod media;
#[cfg(not(target_arch = "wasm32"))]
mod native_editor;
mod render;
mod rows;
mod state;

pub(in crate::shell) use changed_tree::ChangedFileTrees;
pub(in crate::shell) use documents::{DocumentChanges, DocumentStore};
pub(super) use editor_protocol::*;
pub(super) use excalidraw::*;
pub(super) use formats::*;
pub(super) use media::*;
pub(in crate::shell) use rows::FileTreeRows;
pub(in crate::shell) use state::*;

use super::surface_events::SurfaceSource;
use super::*;
use crate::search_suggestions::{
    apply_search_suggestion, effective_selection, folder_request, search_suggestions,
    step_selection,
};

// Shared Markdown column geometry, used by editable and read-only previews.
const MARKDOWN_PADDING_X: f32 = 42.0;
const MARKDOWN_PADDING_Y: f32 = 36.0;
fn markdown_background(dark: bool) -> u32 {
    if dark {
        0x1c1d21
    } else {
        0xffffff
    }
}

#[derive(Clone, Copy)]
pub(super) struct FileViewOptions {
    pub show_path_bar: bool,
}
impl Default for FileViewOptions {
    fn default() -> Self {
        Self {
            show_path_bar: true,
        }
    }
}

impl ChroShell {
    /// Whether `resource` is open in the native Markdown editor. Only native
    /// targets have it; the web edits Markdown in the editor surface.
    pub(super) fn has_native_editor(&self, resource: &FileResourceKey) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.file_native_editors.contains_key(resource);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = resource;
            false
        }
    }

    fn file_uses_large_text_safe_mode(&self, resource: &FileResourceKey, cx: &App) -> bool {
        self.documents.read(cx).get(resource).is_some_and(|state| {
            matches!(
                state,
                FileDocumentState::Ready(file)
                    if !is_markdown_path(&resource.relative_path) && editor_view::is_large_text_safe_mode(Some(file.size))
            )
        })
    }

    fn file_document_size(&self, resource: &FileResourceKey, cx: &App) -> Option<u64> {
        match self.documents.read(cx).get(resource) {
            Some(FileDocumentState::Ready(file)) => Some(file.size),
            _ => None,
        }
    }

    /// Reads every document something shows and this window does not hold.
    pub(super) fn ensure_open_file_documents(&self, cx: &App) {
        for resource in self.document_users() {
            let path = &resource.relative_path;
            if is_direct_binary_view_path(path) || editor_view::is_xlsx_path(path) {
                continue;
            }
            // Runs on every UI feed tick: asking for a document the shell
            // already holds would republish it and wake the feed again.
            if self.documents.read(cx).contains(&resource) {
                continue;
            }
            self.api.request_file_document(resource, false);
        }
    }

    /// HTML opens rendered, in every scope. The flag is recorded once per
    /// resource so a later switch to the source view survives document
    /// refreshes, and it is kept out of the edit-session pass because read-only
    /// scopes (task-run worktrees) never reach that pass.
    fn ensure_html_preview_defaults(&mut self, cx: &App) {
        let html_documents = self
            .documents
            .read(cx)
            .documents()
            .iter()
            .filter(|(resource, state)| {
                matches!(state, FileDocumentState::Ready(_))
                    && editor_view::detect_document_kind(&resource.relative_path, false)
                        == editor_view::DocumentKind::Html
            })
            .map(|(resource, _)| resource.clone())
            .collect::<Vec<_>>();
        for resource in html_documents {
            if self.file_html_initialized.insert(resource.clone()) {
                self.file_editor_preview.insert(resource);
            }
        }
    }

    pub(super) fn ensure_file_editor_sessions(&mut self, cx: &mut Context<Self>) {
        self.release_unused_documents(cx);
        self.ensure_workbooks(cx);
        self.ensure_html_preview_defaults(cx);
        let users = self.document_users();
        let documents = self
            .documents
            .read(cx)
            .documents()
            .iter()
            .filter_map(|(resource, state)| {
                let FileDocumentState::Ready(file) = state else {
                    return None;
                };
                // Only a document something shows gets an editor; one whose
                // last view closed before its read landed is released below.
                if !users.contains(resource) {
                    return None;
                }
                let kind = editor_view::detect_document_kind(&resource.relative_path, false);
                // A base persists through project endpoints only.
                let writable = resource.is_writable()
                    && (kind != editor_view::DocumentKind::Cbase
                        || matches!(resource.scope, backend_protocol::WorkspaceScope::Project(_)));
                if !kind.editable(writable, file.truncated, file.size) {
                    return None;
                }
                // Reconciliation only consumes a new disk revision. Avoid
                // copying the complete loaded file on every housekeeping tick.
                let external_revision = file.revision.as_ref().or(file.modified_at.as_ref());
                if self
                    .file_editor_sessions
                    .get(resource)
                    .is_some_and(|session| {
                        let document = session.doc();
                        document.is_writing()
                            || document.disk_revision.as_ref() == external_revision
                    })
                {
                    return None;
                }
                Some((resource.clone(), file.clone()))
            })
            .collect::<Vec<_>>();
        let mut reconciled = Vec::new();
        for (resource, file) in documents {
            let kind = editor_view::detect_document_kind(&resource.relative_path, false);
            let config = self
                .settings
                .read(cx)
                .editor()
                .current()
                .cloned()
                .unwrap_or_default();
            let (show_line_numbers, text_size, line_height) =
                file_editor_presentation(kind, &config);
            if let Some(session) = self.file_editor_sessions.get(&resource) {
                let external_revision = file.revision.clone().or(file.modified_at.clone());
                let mut document = session.doc();
                // A read landing during our own write says nothing about the
                // file; the document is reconciled once the write settles.
                if external_revision != document.disk_revision && !document.is_writing() {
                    // A scene is JSON the canvas owns: a text merge would corrupt
                    // it, and the view cannot take new text in place anyway.
                    if kind == editor_view::DocumentKind::Excalidraw {
                        document.disk_revision = external_revision;
                        continue;
                    }
                    let change = document
                        .buffer
                        .apply_external_change(&file.content, external_revision.clone());
                    document.disk_revision = external_revision;
                    let next = document.buffer.content();
                    drop(document);
                    if change != editor_view::ExternalChange::Unchanged
                        && !is_markdown_path(&resource.relative_path)
                    {
                        session.input.update(cx, |input, cx| {
                            input.set_content(next, cx);
                        });
                    }
                    reconciled.push((resource, change));
                }
                continue;
            }
            let input = PromptInput::build(cx, self.ui_label("Start writing…", "ここに入力…"));
            let callback_resource = resource.clone();
            let shell = cx.weak_entity();
            input.update(cx, |input, cx| {
                input.set_element_id(
                    format!(
                        "file-editor-input-{}",
                        stable_text_hash(&callback_resource.relative_path)
                    ),
                    cx,
                );
                input.set_max_height(4_096.0, cx);
                input.set_editor_presentation(show_line_numbers, text_size, line_height, cx);
                if !is_markdown_path(&callback_resource.relative_path) {
                    input.set_content(file.content.clone(), cx);
                }
                input.set_on_change(move |content, _window, cx| {
                    let content = content.to_string();
                    let resource = callback_resource.clone();
                    shell
                        .update(cx, |shell, cx| {
                            shell.file_editor_changed(resource, content, cx)
                        })
                        .ok();
                });
            });
            let document = crate::services::DocumentSession::new(
                resource.clone(),
                &file.content,
                file.revision.or(file.modified_at),
            );
            self.file_editor_sessions
                .insert(resource, FileEditorSession { input, document });
        }
        for (resource, change) in reconciled {
            self.sync_file_editor_tab_dirty(&resource);
            if change == editor_view::ExternalChange::Merged {
                self.show_toast(
                    format!(
                        "“{}” has been modified externally, merging changes automatically.",
                        resource.relative_path
                    ),
                    false,
                    cx,
                );
                self.schedule_file_editor_autosave(&resource, cx);
            }
        }
        self.ensure_file_csv_editors(cx);
        self.ensure_cbase_sessions(cx);
        self.ensure_file_frontmatter_editors(cx);
        #[cfg(not(target_arch = "wasm32"))]
        self.ensure_native_markdown_editors(cx);
        self.ensure_file_codemirror_sessions(cx);
        self.ensure_file_excalidraw_sessions(cx);
        self.sync_open_document_subscriptions(cx);
    }

    /// The documents a tab, card or open side panel of this window shows:
    /// their users. A document without one is released once its edits are
    /// saved.
    pub(super) fn document_users(&self) -> HashSet<FileResourceKey> {
        let side_panel = &self.session_cards.side_panel;
        let open_side_panel = side_panel.tab.as_ref().filter(|_| side_panel.is_open());
        self.workspace
            .layout
            .tabs()
            .into_iter()
            .chain(self.empty_pane_drafts.values())
            .chain(self.session_cards.surfaces.values().map(|s| &s.tab))
            .chain(open_side_panel)
            .filter_map(|tab| match &tab.kind {
                TabKind::File { path, task_run_id } => self.file_resource(path, *task_run_id),
                _ => None,
            })
            .collect()
    }

    /// Releases every document nothing shows any more, except one whose
    /// edits are not on disk yet: that one goes once its writer finishes (its
    /// write result runs this again).
    pub(super) fn release_unused_documents(&mut self, cx: &mut Context<Self>) {
        let users = self.document_users();
        let mut held = self
            .documents
            .read(cx)
            .documents()
            .keys()
            .chain(self.file_editor_sessions.keys())
            .chain(self.file_codemirror_sessions.keys())
            .filter(|resource| !users.contains(resource))
            .cloned()
            .collect::<HashSet<_>>();
        #[cfg(not(target_arch = "wasm32"))]
        held.extend(
            self.file_native_editors
                .keys()
                .filter(|resource| !users.contains(resource))
                .cloned(),
        );
        held.extend(
            self.file_native_views
                .borrow()
                .keys()
                .filter(|resource| !users.contains(resource))
                .cloned(),
        );
        for resource in held {
            let unsaved = self
                .file_editor_sessions
                .get(&resource)
                .is_some_and(|session| session.doc().has_unsaved_work());
            if !unsaved {
                self.release_document(&resource, cx);
            }
        }
        self.sync_open_document_subscriptions(cx);
    }

    /// Drops everything this window holds for `resource`: its editors, their
    /// change tracking and native surfaces, its cached text, and the services'
    /// copy of it.
    fn release_document(&mut self, resource: &FileResourceKey, cx: &mut Context<Self>) {
        self.documents.update(cx, |documents, cx| {
            documents.retain(|held| held != resource, cx)
        });
        self.file_editor_sessions.remove(resource);
        self.file_editor_preview.remove(resource);
        self.file_html_initialized.remove(resource);
        self.file_editor_finds.remove(resource);
        self.file_title_focus_out_subscriptions.remove(resource);
        self.file_media_viewers.remove(resource);
        self.pending_file_changes.remove(resource);
        self.file_image_states.remove(resource);
        self.file_native_views.borrow_mut().remove(resource);
        self.file_codemirror_sessions.remove(resource);
        #[cfg(not(target_arch = "wasm32"))]
        self.file_native_editors.remove(resource);
        self.file_excalidraw_sessions.remove(resource);
        self.pending_codemirror_find_requests.remove(resource);
        self.file_document_list_states.borrow_mut().remove(resource);
        self.file_reveal_lines.borrow_mut().remove(resource);
        self.file_reveal_columns.borrow_mut().remove(resource);
        self.file_views.release(resource);
        self.knowledge_views.release(resource);
        self.api.release_file_document(resource);
    }

    /// The documents whose disk changes this window follows: the text
    /// documents it shows. Drawings do not follow the disk: their canvas
    /// cannot take new text in place, and a three-way text merge would
    /// corrupt the scene.
    fn followed_documents(&self, cx: &App) -> Vec<FileResourceKey> {
        let documents = self.documents.read(cx);
        self.document_users()
            .into_iter()
            .filter(|resource| documents.contains(resource) && follows_disk(resource))
            .collect()
    }

    fn sync_open_document_subscriptions(&self, cx: &App) {
        let scopes = self
            .followed_documents(cx)
            .into_iter()
            .map(|resource| resource.scope)
            .collect();
        self.api.sync_open_document_subscriptions(scopes);
    }

    pub(super) fn apply_open_document_invalidation(
        &mut self,
        invalidation: OpenDocumentInvalidation,
        cx: &App,
    ) {
        let followed = self.followed_documents(cx);
        for resource in followed {
            let changed = invalidation.paths.as_ref().is_none_or(|paths| {
                paths.iter().any(|path| {
                    path == &resource.relative_path
                        || path.trim_start_matches('/') == resource.relative_path
                })
            });
            // A change our own write made is reconciled once the write settles.
            let writing = self
                .file_editor_sessions
                .get(&resource)
                .is_some_and(|session| session.doc().is_writing());
            if resource.scope == invalidation.scope && changed && !writing {
                self.api.refresh_file_document(resource);
            }
        }
    }

    pub(super) fn ensure_cbase_sessions(&mut self, cx: &mut Context<Self>) {
        let sources = self
            .documents
            .read(cx)
            .documents()
            .iter()
            .filter_map(|(resource, state)| {
                if self.file_uses_large_text_safe_mode(resource, cx)
                    || editor_view::detect_document_kind(&resource.relative_path, false)
                        != editor_view::DocumentKind::Cbase
                {
                    return None;
                }
                let FileDocumentState::Ready(file) = state else {
                    return None;
                };
                let project_id = self.cbase_project_id(resource)?;
                let (content, revision) = self
                    .file_editor_sessions
                    .get(resource)
                    .map(|editor| {
                        let document = editor.doc();
                        (document.buffer.content(), document.buffer.revision())
                    })
                    .unwrap_or_else(|| (file.content.clone(), stable_text_hash(&file.content)));
                Some((resource.clone(), project_id, content, revision))
            })
            .collect::<Vec<_>>();

        for (resource, project_id, content, source_revision) in sources {
            if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
                if session.source_content == content && session.source_revision == source_revision {
                    continue;
                }
                session.source_content.clone_from(&content);
                session.source_revision = source_revision;
                session.editor = None;
                session.query.set_editing(false);
                self.request_cbase_query(resource, false, false, None, 0, None);
                continue;
            }

            let cached =
                self.knowledge_views
                    .cache
                    .get(project_id, &resource.relative_path, &content);
            let mut query = knowledge_view::CbaseQueryState::default();
            if let Some(document) = cached {
                let generation = query.begin_query(true, false);
                query.publish_query(generation, document, false);
            }
            let silent = query.document.is_some();
            let filter_value_input = crate::input_chrome::build_text_input(cx, "Value");
            let filter_shell = cx.weak_entity();
            let filter_resource = resource.clone();
            filter_value_input.update(cx, |input, _cx| {
                input.set_on_submit(move |_value, _window, cx| {
                    let resource = filter_resource.clone();
                    let _ =
                        filter_shell.update(cx, |shell, cx| shell.add_cbase_filter(resource, cx));
                });
            });
            self.knowledge_views.sessions.insert(
                resource.clone(),
                CbasePaneSession {
                    columns_scroll: ScrollHandle::new(),
                    horizontal_scroll: ScrollHandle::new(),
                    query,
                    source_content: content,
                    source_revision,
                    focus: cx.focus_handle().tab_stop(true),
                    focused: None,
                    editor: None,
                    latest_mutations: HashMap::new(),
                    persist_in_flight: false,
                    persist_queued: false,
                    local_sort: None,
                    local_columns: HashMap::new(),
                    columns_menu_open: false,
                    filter_menu_open: false,
                    filter_value_menu_open: false,
                    sort_menu_open: false,
                    filter_property_menu_open: false,
                    filter_operator_menu_open: false,
                    filter_property_id: None,
                    filter_operator: backend_protocol::FilterOperator::Contains,
                    filter_value_input,
                },
            );
            self.request_cbase_query(resource, silent, false, None, 0, None);
        }

        let subscriptions = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| {
                let TabKind::File { path, task_run_id } = &tab.kind else {
                    return None;
                };
                if task_run_id.is_some()
                    || editor_view::detect_document_kind(path, false)
                        != editor_view::DocumentKind::Cbase
                {
                    return None;
                }
                self.file_resource(path, None)
                    .and_then(|resource| match resource.scope {
                        backend_protocol::WorkspaceScope::Project(project_id) => Some(project_id),
                        backend_protocol::WorkspaceScope::Run(_) => None,
                    })
            })
            .collect();
        self.api.sync_cbase_subscriptions(subscriptions);
    }

    fn cbase_project_id(&self, resource: &FileResourceKey) -> Option<backend_protocol::ProjectId> {
        self.api.workspace_project_id(resource.scope)
    }

    pub(super) fn request_cbase_query(
        &mut self,
        resource: FileResourceKey,
        silent: bool,
        append: bool,
        view_id: Option<String>,
        offset: usize,
        limit: Option<usize>,
    ) {
        let Some(project_id) = self.cbase_project_id(&resource) else {
            return;
        };
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        let generation = session.query.begin_query(silent, append);
        let view_id = view_id.or_else(|| session.query.active_view_id.clone());
        self.api.request_cbase_query(CbaseQueryLoadRequest {
            project_id,
            request: backend_protocol::CbaseQueryRequest {
                content: session.source_content.clone(),
                base_path: Some(resource.relative_path.clone()),
                view_id,
                offset: Some(offset),
                limit: Some(limit.unwrap_or(knowledge_view::CBASE_PAGE_SIZE)),
            },
            generation,
            append,
            resource,
        });
    }

    pub(super) fn cache_cbase_document(&mut self, resource: &FileResourceKey) {
        let backend_protocol::WorkspaceScope::Project(project_id) = resource.scope else {
            return;
        };
        let Some(session) = self.knowledge_views.sessions.get(resource) else {
            return;
        };
        let Some(document) = session.query.document.clone() else {
            return;
        };
        let row_count = session.query.active_rows().len();
        self.knowledge_views.cache.insert(
            project_id,
            resource.relative_path.clone(),
            session.source_content.clone(),
            document,
        );
        if let Some(state) = self
            .knowledge_views
            .list_states
            .borrow_mut()
            .get_mut(resource)
        {
            if state.item_count() != row_count {
                state.reset(row_count);
            }
        }
    }

    pub(super) fn apply_cbase_query_result(
        &mut self,
        outcome: CbaseQueryResult,
        cx: &mut Context<Self>,
    ) {
        let resource = outcome.request.resource.clone();
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        let accepted = match outcome.result {
            Ok(document) => session.query.publish_query(
                outcome.request.generation,
                document,
                outcome.request.append,
            ),
            Err(error) => session.query.fail_query(outcome.request.generation, error),
        };
        if !accepted {
            return;
        }
        if !session.query.editing {
            if let Some(document) = session.query.document.clone() {
                self.knowledge_views.cache.insert(
                    outcome.request.project_id,
                    resource.relative_path.clone(),
                    session.source_content.clone(),
                    document,
                );
                let row_count = session.query.active_rows().len();
                if let Some(state) = self
                    .knowledge_views
                    .list_states
                    .borrow_mut()
                    .get_mut(&resource)
                {
                    if state.item_count() != row_count {
                        state.reset(row_count);
                    }
                }
            }
        }
        cx.notify();
    }

    pub(super) fn apply_cbase_invalidation(
        &mut self,
        invalidation: CbaseInvalidation,
        cx: &mut Context<Self>,
    ) {
        let source_resources = self
            .knowledge_views
            .sessions
            .iter()
            .filter(|(resource, session)| {
                resource.scope == backend_protocol::WorkspaceScope::Project(invalidation.project_id)
                    && knowledge_view::classify_cbase_invalidation(
                        &resource.relative_path,
                        session
                            .query
                            .document
                            .as_ref()
                            .and_then(|document| document.definition.as_ref())
                            .map(|definition| &definition.dataset),
                        invalidation.paths.as_deref(),
                    )
                    .source_changed
            })
            .map(|(resource, _)| resource.clone())
            .collect::<Vec<_>>();
        for resource in source_resources {
            self.api.request_file_document(resource, true);
        }
        let resources = self
            .knowledge_views
            .sessions
            .iter()
            .filter_map(|(resource, session)| {
                if resource.scope
                    != backend_protocol::WorkspaceScope::Project(invalidation.project_id)
                {
                    return None;
                }
                let should_refresh = knowledge_view::classify_cbase_invalidation(
                    &resource.relative_path,
                    session
                        .query
                        .document
                        .as_ref()
                        .and_then(|document| document.definition.as_ref())
                        .map(|definition| &definition.dataset),
                    invalidation.paths.as_deref(),
                )
                .dataset_changed;
                should_refresh.then(|| {
                    let limit = session
                        .query
                        .active_rows()
                        .len()
                        .max(knowledge_view::CBASE_PAGE_SIZE);
                    (resource.clone(), limit)
                })
            })
            .collect::<Vec<_>>();
        for (resource, limit) in resources {
            self.request_cbase_query(resource, true, false, None, 0, Some(limit));
        }
        if !self.knowledge_views.sessions.is_empty() {
            cx.notify();
        }
    }

    pub(super) fn apply_cbase_property_mutation_result(
        &mut self,
        outcome: CbasePropertyMutationResult,
        cx: &mut Context<Self>,
    ) {
        let overlay_key =
            knowledge_view::overlay_key(&outcome.request.file_path, &outcome.request.key);
        let Some(session) = self
            .knowledge_views
            .sessions
            .get_mut(&outcome.request.resource)
        else {
            return;
        };
        if session.latest_mutations.get(&overlay_key) != Some(&outcome.request.id) {
            return;
        }
        session.latest_mutations.remove(&overlay_key);
        if let Err(error) = outcome.result {
            session.query.overlay.remove(&overlay_key);
            self.show_toast(
                if self.locale() == Locale::Ja {
                    format!("プロパティを更新できませんでした（{error}）")
                } else {
                    format!("Failed to update property: {error}")
                },
                true,
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn set_cbase_column_width(
        &mut self,
        resource: &FileResourceKey,
        property_id: &str,
        width: f64,
    ) {
        let Some(session) = self.knowledge_views.sessions.get_mut(resource) else {
            return;
        };
        let Some(document) = session.query.document.as_mut() else {
            return;
        };
        let Some(active_view_id) = session.query.active_view_id.as_deref() else {
            return;
        };
        let visible_columns = document
            .views
            .iter()
            .find(|result| result.view.id == active_view_id)
            .map(|result| knowledge_view::resolve_table_columns(&result.view, &document.properties))
            .unwrap_or_default()
            .into_iter()
            .map(|column| column.property_id)
            .collect::<Vec<_>>();
        let Some(definition) = document.definition.as_mut() else {
            return;
        };
        let Some(view) = definition
            .views
            .iter_mut()
            .find(|view| view.id == active_view_id)
        else {
            return;
        };
        let table = view
            .table
            .get_or_insert_with(|| backend_protocol::CbaseTableView {
                columns: visible_columns,
                column_widths: None,
                row_height: None,
            });
        table
            .column_widths
            .get_or_insert_with(Default::default)
            .insert(property_id.to_owned(), width);
        let updated_view = view.clone();
        if let Some(result) = document
            .views
            .iter_mut()
            .find(|result| result.view.id == active_view_id)
        {
            result.view = updated_view;
        }
        if let Some(state) = self.knowledge_views.list_states.borrow().get(resource) {
            let count = state.item_count();
            state.reset(count);
        }
    }

    pub(super) fn cycle_cbase_sort(
        &mut self,
        resource: FileResourceKey,
        property_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.knowledge_views.sessions.get(&resource) else {
            return;
        };
        let Some(document) = session.query.document.as_ref() else {
            return;
        };
        let kind = document
            .properties
            .get(&property_id)
            .map_or(backend_protocol::CbasePropertyType::Text, |property| {
                property.property_type
            });
        let current = if document.is_query_language || session.local_sort.is_some() {
            session.local_sort.as_ref()
        } else {
            document
                .definition
                .as_ref()
                .and_then(|definition| {
                    definition.views.iter().find(|view| {
                        Some(view.id.as_str()) == session.query.active_view_id.as_deref()
                    })
                })
                .and_then(|view| view.sort.as_ref())
                .and_then(|sort| sort.first())
        };
        let sort = knowledge_view::next_header_sort(current, &property_id, kind);
        self.set_cbase_sort(resource, Some(sort), cx);
    }

    pub(super) fn set_cbase_sort(
        &mut self,
        resource: FileResourceKey,
        sort: Option<backend_protocol::CbaseSort>,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        let Some(document) = session.query.document.as_mut() else {
            return;
        };
        session.sort_menu_open = false;
        if document.is_query_language
            || !matches!(resource.scope, backend_protocol::WorkspaceScope::Project(_))
            || resource.workspace_root.is_some()
            || resource.is_external()
        {
            session.local_sort = sort;
            cx.notify();
            return;
        }
        let Some(definition) = document.definition.as_mut() else {
            return;
        };
        let Some(view) = definition
            .views
            .iter_mut()
            .find(|view| Some(view.id.as_str()) == session.query.active_view_id.as_deref())
        else {
            return;
        };
        view.sort = sort.map(|sort| vec![sort]);
        let updated = view.clone();
        if let Some(result) = document
            .views
            .iter_mut()
            .find(|result| result.view.id == updated.id)
        {
            result.view = updated;
        }
        self.persist_cbase_definition(resource, cx);
    }

    pub(super) fn toggle_cbase_columns_menu(
        &mut self,
        resource: FileResourceKey,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
            session.columns_menu_open = open;
            cx.notify();
        }
    }

    pub(super) fn toggle_cbase_column(
        &mut self,
        resource: FileResourceKey,
        property_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        let Some(document) = session.query.document.as_mut() else {
            return;
        };
        let Some(active_view_id) = session.query.active_view_id.clone() else {
            return;
        };
        let Some(active_view) = document
            .definition
            .as_ref()
            .and_then(|definition| {
                definition
                    .views
                    .iter()
                    .find(|view| view.id == active_view_id)
            })
            .cloned()
        else {
            return;
        };
        let default_ids = knowledge_view::resolve_table_columns(&active_view, &document.properties)
            .into_iter()
            .map(|column| column.property_id)
            .collect::<Vec<_>>();
        let mut visible = session
            .local_columns
            .get(&active_view_id)
            .cloned()
            .unwrap_or(default_ids);
        if visible.iter().any(|id| id == &property_id) {
            if visible.len() == 1 {
                return;
            }
            visible.retain(|id| id != &property_id);
        } else {
            visible.push(property_id);
        }
        if document.is_query_language {
            session.local_columns.insert(active_view_id, visible);
            cx.notify();
            return;
        }
        let Some(definition) = document.definition.as_mut() else {
            return;
        };
        let Some(view) = definition
            .views
            .iter_mut()
            .find(|view| view.id == active_view_id)
        else {
            return;
        };
        let table = view
            .table
            .get_or_insert_with(backend_protocol::CbaseTableView::default);
        table.columns = visible;
        let updated_view = view.clone();
        if let Some(result) = document
            .views
            .iter_mut()
            .find(|result| result.view.id == active_view_id)
        {
            result.view = updated_view;
        }
        self.persist_cbase_definition(resource, cx);
    }

    pub(super) fn set_cbase_filter_property(
        &mut self,
        resource: FileResourceKey,
        property_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        let property_type = session
            .query
            .document
            .as_ref()
            .and_then(|document| document.properties.get(&property_id))
            .map(|property| property.property_type);
        if property_type == Some(backend_protocol::CbasePropertyType::Checkbox) {
            session
                .filter_value_input
                .update(cx, |input, cx| input.set_content("true", cx));
        }
        session.filter_property_id = Some(property_id);
        session.filter_operator = cbase_default_filter_operator(property_type);
        session.filter_property_menu_open = false;
        cx.notify();
    }

    pub(super) fn set_cbase_filter_operator(
        &mut self,
        resource: FileResourceKey,
        operator: backend_protocol::FilterOperator,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
            session.filter_operator = operator;
            session.filter_operator_menu_open = false;
            cx.notify();
        }
    }

    pub(super) fn add_cbase_filter(&mut self, resource: FileResourceKey, cx: &mut Context<Self>) {
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        let Some(property_id) = session.filter_property_id.clone() else {
            return;
        };
        let operator = session.filter_operator;
        let input = session.filter_value_input.clone();
        let raw = input.read(cx).content().trim().to_owned();
        let Some(document) = session.query.document.as_mut() else {
            return;
        };
        if document.is_query_language {
            return;
        }
        let property_type = document
            .properties
            .get(&property_id)
            .map(|property| property.property_type);
        let value = if matches!(
            operator,
            backend_protocol::FilterOperator::IsEmpty
                | backend_protocol::FilterOperator::IsNotEmpty
        ) {
            None
        } else {
            Some(match property_type {
                Some(backend_protocol::CbasePropertyType::Checkbox) => {
                    serde_json::Value::Bool(raw.eq_ignore_ascii_case("true"))
                }
                Some(backend_protocol::CbasePropertyType::Number) => raw
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map_or_else(|| serde_json::Value::String(raw), serde_json::Value::Number),
                _ => serde_json::Value::String(raw),
            })
        };
        let Some(active_view_id) = session.query.active_view_id.as_deref() else {
            return;
        };
        let Some(definition) = document.definition.as_mut() else {
            return;
        };
        let Some(view) = definition
            .views
            .iter_mut()
            .find(|view| view.id == active_view_id)
        else {
            return;
        };
        view.filters
            .get_or_insert_with(Vec::new)
            .push(backend_protocol::CbaseFilter::Condition(
                backend_protocol::CbaseFilterCondition {
                    property: property_id,
                    op: operator,
                    value,
                },
            ));
        let updated_view = view.clone();
        if let Some(result) = document
            .views
            .iter_mut()
            .find(|result| result.view.id == active_view_id)
        {
            result.view = updated_view;
        }
        session.filter_property_id = None;
        session.filter_menu_open = false;
        session.filter_operator = backend_protocol::FilterOperator::Contains;
        cx.defer(move |cx| input.update(cx, |input, cx| input.set_content("", cx)));
        self.persist_cbase_definition(resource, cx);
    }

    pub(super) fn remove_cbase_filter(
        &mut self,
        resource: FileResourceKey,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        let Some(document) = session.query.document.as_mut() else {
            return;
        };
        if document.is_query_language {
            return;
        }
        let Some(active_view_id) = session.query.active_view_id.as_deref() else {
            return;
        };
        let Some(view) = document.definition.as_mut().and_then(|definition| {
            definition
                .views
                .iter_mut()
                .find(|view| view.id == active_view_id)
        }) else {
            return;
        };
        let Some(filters) = view.filters.as_mut() else {
            return;
        };
        if index >= filters.len() {
            return;
        }
        filters.remove(index);
        if filters.is_empty() {
            view.filters = None;
        }
        let updated_view = view.clone();
        if let Some(result) = document
            .views
            .iter_mut()
            .find(|result| result.view.id == active_view_id)
        {
            result.view = updated_view;
        }
        self.persist_cbase_definition(resource, cx);
    }

    pub(super) fn persist_cbase_definition(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        if resource.is_external() || resource.workspace_root.is_some() {
            return;
        }
        let backend_protocol::WorkspaceScope::Project(project_id) = resource.scope else {
            return;
        };
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        if session.persist_in_flight {
            session.persist_queued = true;
            return;
        }
        let Some(document) = session.query.document.as_ref() else {
            return;
        };
        if document.is_query_language {
            return;
        }
        let Some(definition) = document.definition.clone() else {
            return;
        };
        session.persist_in_flight = true;
        session.persist_queued = false;
        let base_path = resource.relative_path.clone();
        self.api.request_cbase_persist(CbasePersistLoadRequest {
            project_id,
            resource: resource.clone(),
            source_revision: session.source_revision,
            request: backend_protocol::PersistInput {
                expected_revision: self
                    .file_editor_sessions
                    .get(&resource)
                    .and_then(|editor| editor.doc().disk_revision.clone()),
                base_path,
                definition,
                properties: document.properties.clone(),
                view_id: session.query.active_view_id.clone(),
            },
        });
        cx.notify();
    }

    pub(super) fn apply_cbase_persist_result(
        &mut self,
        outcome: CbasePersistResult,
        cx: &mut Context<Self>,
    ) {
        let resource = outcome.request.resource.clone();
        let queued = self
            .knowledge_views
            .sessions
            .get(&resource)
            .is_some_and(|session| session.persist_queued);
        if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
            session.persist_in_flight = false;
        }
        let current_revision = self
            .file_editor_sessions
            .get(&resource)
            .map(|editor| editor.doc().buffer.revision());
        if current_revision != Some(outcome.request.source_revision) {
            if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
                session.persist_queued = false;
            }
            self.show_toast(
                self.ui_label("The .cbase source changed while view settings were saving. Your source was kept.", "表示設定の保存中に .cbase ファイルが変更されたため、上書きせずに編集内容を残しました。")
                    .into(),
                true,
                cx,
            );
            if let Some(session) = self.knowledge_views.sessions.get(&resource) {
                let limit = session
                    .query
                    .active_rows()
                    .len()
                    .max(knowledge_view::CBASE_PAGE_SIZE);
                self.request_cbase_query(resource, true, false, None, 0, Some(limit));
            }
            return;
        }
        match outcome.result {
            Ok(result) => {
                if let Some(editor) = self.file_editor_sessions.get(&resource) {
                    {
                        let mut document = editor.doc();
                        let disk_revision = result
                            .revision
                            .clone()
                            .or_else(|| document.disk_revision.clone());
                        document.disk_revision = disk_revision.clone();
                        document.buffer =
                            editor_view::TextBuffer::new(&result.content, disk_revision);
                    }
                    editor.input.update(cx, |input, cx| {
                        input.set_content(result.content.clone(), cx)
                    });
                }
                self.documents.update(cx, |documents, cx| {
                    documents.record_written(
                        &resource,
                        &result.content,
                        result.revision.clone(),
                        cx,
                    )
                });
                if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
                    session.source_content.clone_from(&result.content);
                    session.source_revision = self
                        .file_editor_sessions
                        .get(&resource)
                        .map_or(session.source_revision, |editor| {
                            editor.doc().buffer.revision()
                        });
                    if !queued {
                        let generation = session.query.begin_query(true, false);
                        session
                            .query
                            .publish_query(generation, result.document.clone(), false);
                        self.knowledge_views.cache.insert(
                            outcome.request.project_id,
                            resource.relative_path.clone(),
                            result.content,
                            result.document,
                        );
                    }
                }
                self.sync_file_editor_tab_dirty(&resource);
            }
            Err(error) => {
                if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
                    session.query.load_error = Some(error);
                }
                cx.notify();
                return;
            }
        }
        if queued {
            self.persist_cbase_definition(resource, cx);
        }
        cx.notify();
    }

    pub(super) fn select_cbase_view(
        &mut self,
        resource: FileResourceKey,
        view_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        if session.query.active_view_id.as_deref() == Some(view_id.as_str()) {
            return;
        }
        session.query.active_view_id = Some(view_id.clone());
        session.focused = None;
        session.editor = None;
        session.query.set_editing(false);
        self.knowledge_views
            .list_states
            .borrow_mut()
            .remove(&resource);
        self.request_cbase_query(resource, false, false, Some(view_id), 0, None);
        cx.notify();
    }

    pub(super) fn load_more_cbase(&mut self, resource: FileResourceKey, cx: &mut Context<Self>) {
        let Some(session) = self.knowledge_views.sessions.get(&resource) else {
            return;
        };
        let rows = session.query.active_rows().len();
        let has_more = session
            .query
            .document
            .as_ref()
            .and_then(|document| {
                let active = session.query.active_view_id.as_deref();
                document
                    .views
                    .iter()
                    .find(|result| Some(result.view.id.as_str()) == active)
                    .or_else(|| document.views.first())
            })
            .is_some_and(|result| result.has_more);
        if !has_more || session.query.loading_more {
            return;
        }
        self.request_cbase_query(resource, true, true, None, rows, None);
        cx.notify();
    }

    pub(super) fn create_cbase_note(&mut self, resource: FileResourceKey, cx: &mut Context<Self>) {
        let backend_protocol::WorkspaceScope::Project(project_id) = resource.scope else {
            return;
        };
        let Some(session) = self.knowledge_views.sessions.get(&resource) else {
            return;
        };
        let Some(document) = session.query.document.as_ref() else {
            return;
        };
        let Some(definition) = document.definition.as_ref() else {
            return;
        };
        let Some(active_view) = definition
            .views
            .iter()
            .find(|view| Some(view.id.as_str()) == session.query.active_view_id.as_deref())
            .or_else(|| definition.views.first())
        else {
            return;
        };
        let folder = definition
            .template
            .as_ref()
            .map(|template| template.folder.clone())
            .unwrap_or_else(|| knowledge_view::dataset_folder(Some(&definition.dataset)));
        let rows = document
            .views
            .iter()
            .flat_map(|result| result.rows.iter())
            .map(|row| row.file_path.as_str())
            .collect::<Vec<_>>();
        let relative_path = knowledge_view::next_untitled_path(&folder, rows);
        let mut content = knowledge_view::new_note_content(active_view, &document.properties);
        if let Some(body) = definition
            .template
            .as_ref()
            .and_then(|template| template.body.as_ref())
        {
            content.push_str(body);
        }
        let operation = WorkspaceFileOperation::CreateFile {
            project_id,
            relative_path: relative_path.clone(),
            content,
        };
        let id = self.api.request_workspace_file_operation(operation.clone());
        self.pending_workspace_file_operations.insert(id, operation);
        if let Some(note) = FileResourceKey::new(resource.scope, relative_path) {
            self.pending_cbase_new_notes.insert(id, note);
        }
        cx.notify();
    }

    pub(super) fn mutate_cbase_property(
        &mut self,
        resource: FileResourceKey,
        file_path: String,
        property_id: String,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        let backend_protocol::WorkspaceScope::Project(project_id) = resource.scope else {
            return;
        };
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        let Some(property) = session
            .query
            .document
            .as_ref()
            .and_then(|document| document.properties.get(&property_id))
        else {
            return;
        };
        if !knowledge_view::is_editable_property(Some(property)) {
            return;
        }
        let frontmatter_key = property.key.clone();
        session
            .query
            .optimistic_property(&file_path, &frontmatter_key, value.clone());
        let id = self.api.request_cbase_property_mutation(
            resource.clone(),
            project_id,
            file_path.clone(),
            frontmatter_key.clone(),
            value,
        );
        session.latest_mutations.insert(
            knowledge_view::overlay_key(&file_path, &frontmatter_key),
            id,
        );
        cx.notify();
    }

    pub(super) fn begin_cbase_cell_edit(
        &mut self,
        resource: FileResourceKey,
        position: knowledge_view::CellPosition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.knowledge_views.sessions.get(&resource) else {
            return;
        };
        let Some(document) = session.query.document.as_ref() else {
            return;
        };
        let Some(view) = document
            .views
            .iter()
            .find(|result| Some(result.view.id.as_str()) == session.query.active_view_id.as_deref())
            .or_else(|| document.views.first())
        else {
            return;
        };
        let columns = cbase_session_columns(session, &view.view, &document.properties);
        let rows = cbase_session_rows(session);
        let Some(row) = rows.get(position.row) else {
            return;
        };
        let Some(column) = columns.get(position.column) else {
            return;
        };
        if position.column == 0
            || column.property_type == backend_protocol::CbasePropertyType::Checkbox
            || !knowledge_view::is_editable_property(document.properties.get(&column.property_id))
        {
            return;
        }
        let value =
            knowledge_view::resolve_property_value(row, &column.property_id, &document.properties)
                .unwrap_or(serde_json::Value::Null);
        let initial = match column.property_type {
            backend_protocol::CbasePropertyType::Date => {
                knowledge_view::to_date_input_value(&value)
            }
            backend_protocol::CbasePropertyType::MultiSelect => value
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default(),
            _ => value.as_str().map_or_else(
                || {
                    if value.is_null() {
                        String::new()
                    } else {
                        value.to_string()
                    }
                },
                str::to_owned,
            ),
        };
        let select_options = if column.property_type == backend_protocol::CbasePropertyType::Select
        {
            knowledge_view::derive_select_options(
                document.properties.get(&column.property_id),
                &rows,
            )
        } else {
            Vec::new()
        };
        let select_menu_open = !select_options.is_empty();
        let date_picker_open = column.property_type == backend_protocol::CbasePropertyType::Date;
        let date_month = knowledge_view::date_picker_month(&value, self.local_now().date_naive());
        let table_focus = session.focus.clone();
        let input = crate::input_chrome::build_text_input(cx, "Value");
        let submit_shell = cx.weak_entity();
        let submit_resource = resource.clone();
        input.update(cx, |input, cx| {
            input.set_content(initial, cx);
            input.set_on_submit(move |text, window, cx| {
                let text = text.to_owned();
                let resource = submit_resource.clone();
                let _ = submit_shell.update(cx, |shell, cx| {
                    shell.commit_cbase_cell_edit(resource, text, cx)
                });
                table_focus.focus(window, cx);
            });
        });
        let focus = input.read(cx).focus_handle();
        let blur_resource = resource.clone();
        let focus_out_subscription =
            cx.on_focus_out(&focus, window, move |shell, _event, _window, cx| {
                let text = shell
                    .knowledge_views
                    .sessions
                    .get(&blur_resource)
                    .and_then(|session| {
                        session
                            .editor
                            .as_ref()
                            .map(|editor| editor.input.read(cx).content().to_owned())
                    });
                if let Some(text) = text {
                    shell.commit_cbase_cell_edit(blur_resource.clone(), text, cx);
                }
            });
        if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
            session.focused = Some(position);
            session.query.set_editing(true);
            session.editor = Some(CbaseCellEditorSession {
                input,
                position,
                file_path: row.file_path.clone(),
                property_id: column.property_id.clone(),
                property_type: column.property_type,
                select_options,
                select_menu_open,
                date_picker_open,
                date_month,
                _focus_out_subscription: focus_out_subscription,
            });
        }
        if select_menu_open || date_picker_open {
            if let Some(session) = self.knowledge_views.sessions.get(&resource) {
                session.focus.focus(window, cx);
            }
        } else {
            focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn commit_cbase_cell_edit(
        &mut self,
        resource: FileResourceKey,
        text: String,
        cx: &mut Context<Self>,
    ) {
        let Some((editor, property_type)) =
            self.knowledge_views
                .sessions
                .get(&resource)
                .and_then(|session| {
                    let editor = session.editor.as_ref()?;
                    let property_type = session
                        .query
                        .document
                        .as_ref()?
                        .properties
                        .get(&editor.property_id)?
                        .property_type;
                    Some((
                        (
                            editor.file_path.clone(),
                            editor.property_id.clone(),
                            editor.position,
                        ),
                        property_type,
                    ))
                })
        else {
            return;
        };
        if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
            session.editor = None;
            session.query.set_editing(false);
            session.focused = Some(editor.2);
        }
        self.cache_cbase_document(&resource);
        self.mutate_cbase_property(
            resource,
            editor.0,
            editor.1,
            knowledge_view::coerce_cell_text(property_type, &text),
            cx,
        );
    }

    pub(super) fn cancel_cbase_cell_edit(
        &mut self,
        resource: FileResourceKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.knowledge_views.sessions.get_mut(&resource) else {
            return;
        };
        session.editor = None;
        session.query.set_editing(false);
        session.focus.focus(window, cx);
        self.cache_cbase_document(&resource);
        cx.notify();
    }

    pub(super) fn shift_cbase_date_picker_month(
        &mut self,
        resource: FileResourceKey,
        delta: i32,
        cx: &mut Context<Self>,
    ) {
        let Some(editor) = self
            .knowledge_views
            .sessions
            .get_mut(&resource)
            .and_then(|session| session.editor.as_mut())
        else {
            return;
        };
        if editor.property_type != backend_protocol::CbasePropertyType::Date {
            return;
        }
        editor.date_month = knowledge_view::shift_date_picker_month(editor.date_month, delta);
        editor.date_picker_open = true;
        cx.notify();
    }

    pub(super) fn show_cbase_custom_date_input(
        &mut self,
        resource: FileResourceKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self
            .knowledge_views
            .sessions
            .get_mut(&resource)
            .and_then(|session| session.editor.as_mut())
            .map(|editor| {
                editor.date_picker_open = false;
                editor.input.clone()
            })
        else {
            return;
        };
        input.read(cx).focus_handle().focus(window, cx);
        cx.notify();
    }

    pub(super) fn select_cbase_cell(
        &mut self,
        resource: FileResourceKey,
        position: knowledge_view::CellPosition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending_commit = self
            .knowledge_views
            .sessions
            .get(&resource)
            .and_then(|session| {
                session.editor.as_ref().and_then(|editor| {
                    (editor.position != position)
                        .then(|| editor.input.read(cx).content().to_owned())
                })
            });
        if let Some(text) = pending_commit {
            self.commit_cbase_cell_edit(resource.clone(), text, cx);
        }
        let Some(session) = self.knowledge_views.sessions.get(&resource) else {
            return;
        };
        let Some(document) = session.query.document.as_ref() else {
            return;
        };
        let Some(view) = document
            .views
            .iter()
            .find(|result| Some(result.view.id.as_str()) == session.query.active_view_id.as_deref())
            .or_else(|| document.views.first())
        else {
            return;
        };
        let columns = cbase_session_columns(session, &view.view, &document.properties);
        let rows = cbase_session_rows(session);
        let Some(row) = rows.get(position.row) else {
            return;
        };
        let Some(column) = columns.get(position.column) else {
            return;
        };
        let row_path = row.file_path.clone();
        let property_id = column.property_id.clone();
        let property_type = column.property_type;
        let checkbox_value =
            (property_type == backend_protocol::CbasePropertyType::Checkbox).then(|| {
                knowledge_view::resolve_property_value(row, &property_id, &document.properties)
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false)
            });
        let focus = session.focus.clone();
        if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
            session.focused = Some(position);
        }
        focus.focus(window, cx);
        if position.column == 0 {
            self.open_workspace_file(resource.scope, row_path, cx);
            return;
        }
        if let Some(current) = checkbox_value {
            self.mutate_cbase_property(
                resource,
                row_path,
                property_id,
                serde_json::Value::Bool(!current),
                cx,
            );
            return;
        }
        self.begin_cbase_cell_edit(resource, position, window, cx);
    }

    pub(super) fn handle_cbase_key_down(
        &mut self,
        resource: FileResourceKey,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_lowercase();
        if key == "escape" {
            if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
                if session.filter_menu_open || session.sort_menu_open || session.columns_menu_open {
                    session.filter_menu_open = false;
                    session.filter_property_menu_open = false;
                    session.filter_operator_menu_open = false;
                    session.filter_value_menu_open = false;
                    session.sort_menu_open = false;
                    session.columns_menu_open = false;
                    window.prevent_default();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            }
        }
        if self
            .knowledge_views
            .sessions
            .get(&resource)
            .is_some_and(|session| session.editor.is_some())
        {
            if key == "escape" {
                self.cancel_cbase_cell_edit(resource, window, cx);
                window.prevent_default();
                cx.stop_propagation();
            }
            return;
        }
        let Some(session) = self.knowledge_views.sessions.get(&resource) else {
            return;
        };
        let Some(document) = session.query.document.as_ref() else {
            return;
        };
        let Some(view) = document
            .views
            .iter()
            .find(|result| Some(result.view.id.as_str()) == session.query.active_view_id.as_deref())
            .or_else(|| document.views.first())
        else {
            return;
        };
        let rows = cbase_session_rows(session);
        let columns = cbase_session_columns(session, &view.view, &document.properties);
        let position = session
            .focused
            .unwrap_or(knowledge_view::CellPosition { row: 0, column: 0 });
        if key == "space"
            && columns.get(position.column).is_none_or(|column| {
                column.property_type != backend_protocol::CbasePropertyType::Checkbox
            })
        {
            return;
        }
        if matches!(key.as_str(), "enter" | "return" | "space") {
            self.select_cbase_cell(resource, position, window, cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if key == "escape" {
            if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
                session.focused = None;
            }
            cx.notify();
            return;
        }
        let navigation = match key.as_str() {
            "up" | "arrowup" => knowledge_view::CellNavigation::Up,
            "down" | "arrowdown" => knowledge_view::CellNavigation::Down,
            "left" | "arrowleft" => knowledge_view::CellNavigation::Left,
            "right" | "arrowright" => knowledge_view::CellNavigation::Right,
            "tab" => knowledge_view::CellNavigation::Tab,
            _ => return,
        };
        if let Some(next) =
            knowledge_view::move_cell_focus(position, navigation, rows.len(), columns.len())
        {
            let cell_left = columns
                .iter()
                .take(next.column)
                .map(|column| column.width.unwrap_or(knowledge_view::DEFAULT_COLUMN_WIDTH) as f32)
                .sum();
            let cell_width = columns[next.column]
                .width
                .unwrap_or(knowledge_view::DEFAULT_COLUMN_WIDTH)
                as f32;
            super::render::reveal_horizontal_interval(
                &session.horizontal_scroll,
                cell_left,
                cell_width,
            );
            if let Some(session) = self.knowledge_views.sessions.get_mut(&resource) {
                session.focused = Some(next);
                session.focus.focus(window, cx);
            }
            if let Some(state) = self.knowledge_views.list_states.borrow().get(&resource) {
                state.scroll_to_reveal_item(next.row);
            }
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn ensure_file_codemirror_sessions(&mut self, cx: &App) {
        let renders_in_codemirror = |shell: &Self, resource: &FileResourceKey| {
            if is_markdown_path(&resource.relative_path) {
                return false;
            }
            let size = shell.file_document_size(resource, cx);
            let structured = match editor_view::detect_document_kind(&resource.relative_path, false)
            {
                editor_view::DocumentKind::Csv { .. } => None,
                editor_view::DocumentKind::Excalidraw => Some(editor_view::StructuredViewer::Scene),
                editor_view::DocumentKind::Cbase => Some(editor_view::StructuredViewer::Base),
                _ => None,
            };
            structured.is_none_or(|viewer| !editor_view::opens_in_structured_viewer(viewer, size))
        };
        let mut sources = self
            .file_editor_sessions
            .iter()
            .filter(|(resource, _)| renders_in_codemirror(self, resource))
            .map(|(resource, editor)| {
                let document = editor.doc();
                (
                    resource.clone(),
                    document.buffer.content(),
                    document.disk_revision.clone(),
                )
            })
            .collect::<Vec<_>>();
        // Resources without an edit session (task-run worktrees, external
        // absolute paths) still get a read-only source view; the fetched
        // document is its source of truth.
        sources.extend(self.documents.read(cx).documents().iter().filter_map(
            |(resource, state)| {
                if resource.is_writable()
                    || self.file_editor_sessions.contains_key(resource)
                    || !renders_in_codemirror(self, resource)
                {
                    return None;
                }
                let FileDocumentState::Ready(file) = state else {
                    return None;
                };
                Some((
                    resource.clone(),
                    file.content.clone(),
                    file.revision.clone().or_else(|| file.modified_at.clone()),
                ))
            },
        ));
        let mut synchronize = Vec::new();
        let mut metadata_updates = Vec::new();
        for (resource, content, external_revision) in sources {
            if let Some(session) = self.file_codemirror_sessions.get_mut(&resource) {
                if session.source_external_revision != external_revision {
                    session.source_external_revision = external_revision;
                    if !session.native_view.is_mounted() {
                        session.initial_content.clone_from(&content);
                    }
                    let body = editor_view::FrontmatterDocument::parse(&content)
                        .body
                        .to_string();
                    if !session.frontmatter_native_view.is_mounted() {
                        session.initial_frontmatter_body.clone_from(&body);
                    }
                    metadata_updates.push((
                        resource.clone(),
                        content.clone(),
                        session.frontmatter_native_view.clone(),
                    ));
                    synchronize.push((session.native_view.clone(), content));
                    synchronize.push((session.frontmatter_native_view.clone(), body));
                }
                continue;
            }
            let initial_frontmatter_metadata =
                self.file_frontmatter_metadata(&resource, &content, cx);
            let native_view = self.surface_slot(SurfaceSource::CodeMirror(
                resource.clone(),
                CodeMirrorSurface::Editor,
            ));
            let frontmatter_native_view = self.surface_slot(SurfaceSource::CodeMirror(
                resource.clone(),
                CodeMirrorSurface::FrontmatterBody,
            ));
            self.file_codemirror_sessions.insert(
                resource,
                FileCodeMirrorSession {
                    initial_frontmatter_metadata,
                    ready: false,
                    native_view,
                    initial_frontmatter_body: editor_view::FrontmatterDocument::parse(&content)
                        .body
                        .to_string(),
                    initial_content: content,
                    frontmatter_native_view,
                    frontmatter_ready: false,
                    source_external_revision: external_revision,
                    sent_change_base: None,
                    sent_frontmatter_change_base: None,
                    changes: None,
                },
            );
        }
        for (resource, content, view) in metadata_updates {
            let metadata = self.file_frontmatter_metadata(&resource, &content, cx);
            if !view.is_mounted() {
                if let Some(session) = self.file_codemirror_sessions.get_mut(&resource) {
                    session.initial_frontmatter_metadata = metadata.clone();
                }
            }
            evaluate_codemirror_command(
                &view,
                serde_json::json!({ "name": "set-frontmatter", "value": metadata }),
            );
        }
        for (native_view, content) in synchronize {
            evaluate_codemirror_command(
                &native_view,
                serde_json::json!({
                    "name": "set-content",
                    "value": content,
                }),
            );
        }
    }

    pub(super) fn apply_editor_presentation_to_fallbacks(&self, cx: &mut Context<Self>) {
        let config = self
            .settings
            .read(cx)
            .editor()
            .current()
            .cloned()
            .unwrap_or_default();
        for (resource, session) in &self.file_editor_sessions {
            let kind = editor_view::detect_document_kind(&resource.relative_path, false);
            let (show_line_numbers, text_size, line_height) =
                file_editor_presentation(kind, &config);
            session.input.update(cx, |input, cx| {
                input.set_editor_presentation(show_line_numbers, text_size, line_height, cx);
            });
        }
    }

    pub(super) fn ensure_file_excalidraw_sessions(&mut self, cx: &mut Context<Self>) {
        let sources = self
            .documents
            .read(cx)
            .documents()
            .iter()
            .filter_map(|(resource, state)| {
                if self.file_excalidraw_sessions.contains_key(resource)
                    || editor_view::detect_document_kind(&resource.relative_path, false)
                        != editor_view::DocumentKind::Excalidraw
                {
                    return None;
                }
                let FileDocumentState::Ready(file) = state else {
                    return None;
                };
                let content = self
                    .file_editor_sessions
                    .get(resource)
                    .map(|editor| editor.doc().buffer.content())
                    .unwrap_or_else(|| file.content.clone());
                Some((resource.clone(), content))
            })
            .collect::<Vec<_>>();
        for (resource, content) in sources {
            let pending_file_ids = self
                .pending_excalidraw_asset_uploads
                .values()
                .filter(|upload| upload.resource == resource)
                .map(|upload| upload.file_id.as_str())
                .collect::<HashSet<_>>();
            let mut uploaded_file_refs = excalidraw_file_refs(&content);
            uploaded_file_refs.retain(|file_id, _| !pending_file_ids.contains(file_id.as_str()));
            let native_view = self.surface_slot(SurfaceSource::Drawing(resource.clone()));
            self.file_excalidraw_sessions.insert(
                resource.clone(),
                FileExcalidrawSession {
                    native_view,
                    initial_document: None,
                    embedded_at_load: excalidraw_embedded_file_ids(&content),
                    uploaded_file_refs,
                },
            );
            self.load_excalidraw_document(resource, content, cx);
        }
    }

    /// Reads the images a drawing references through the host, then opens
    /// the drawing with them embedded.
    pub(super) fn load_excalidraw_document(
        &mut self,
        resource: FileResourceKey,
        content: String,
        cx: &mut Context<Self>,
    ) {
        let reads = self
            .excalidraw_image_paths(&resource, &content)
            .into_iter()
            .map(|(file_id, mime_type, path)| {
                let read = self.host.asset(path);
                async move { (file_id, mime_type, read.await) }
            })
            .collect::<Vec<_>>();
        cx.spawn(async move |shell, cx| {
            let images = futures::future::join_all(reads).await;
            let _ = shell.update(cx, |shell, cx| {
                let document = shell.prepare_excalidraw_document(&resource, &content, images);
                if let Some(session) = shell.file_excalidraw_sessions.get_mut(&resource) {
                    session.initial_document = Some(document);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The images a drawing references: their file id, MIME type and the
    /// server-relative path of their bytes.
    fn excalidraw_image_paths(
        &self,
        resource: &FileResourceKey,
        content: &str,
    ) -> Vec<(String, String, String)> {
        let normalized = normalized_excalidraw_document(content);
        let Ok(document) = serde_json::from_str::<serde_json::Value>(&normalized) else {
            return Vec::new();
        };
        let Some(refs) = document
            .get("fileRefs")
            .and_then(serde_json::Value::as_object)
        else {
            return Vec::new();
        };
        let scope = match resource.scope {
            backend_protocol::WorkspaceScope::Project(id) => {
                backend_protocol::GitScope::Project(id)
            }
            backend_protocol::WorkspaceScope::Run(id) => backend_protocol::GitScope::Run(id),
        };
        refs.iter()
            .filter_map(|(file_id, reference)| {
                let path = reference.get("path").and_then(serde_json::Value::as_str)?;
                let mime_type = reference
                    .get("mimeType")
                    .and_then(serde_json::Value::as_str)
                    .filter(|mime| mime.starts_with("image/"))?;
                let bytes_path = if resource.is_external() {
                    let resolved = resolve_editor_workspace_path(&resource.relative_path, path)?;
                    crate::services::backend::resource_path(|origin| {
                        backend_protocol::client::workspace_binary_file_url(origin, &resolved)
                    })?
                } else {
                    let reference = FileResourceKey::new(resource.scope, path)?;
                    crate::services::backend::resource_path(|origin| {
                        backend_protocol::client::scoped_binary_file_url(
                            origin,
                            scope,
                            &reference.relative_path,
                        )
                    })?
                };
                Some((file_id.clone(), mime_type.to_owned(), bytes_path))
            })
            .collect()
    }

    /// The drawing's document with `images` (file id, MIME type, read
    /// outcome) embedded, up to 64 MiB of them.
    pub(super) fn prepare_excalidraw_document(
        &self,
        resource: &FileResourceKey,
        content: &str,
        images: Vec<(
            String,
            String,
            Result<ui_core::host::Response, ui_core::host::HostError>,
        )>,
    ) -> String {
        let normalized = normalized_excalidraw_document(content);
        let Ok(mut document) = serde_json::from_str::<serde_json::Value>(&normalized) else {
            return empty_excalidraw_document();
        };
        document["language"] = serde_json::json!(self.locale().language_tag());
        let mut loaded = serde_json::Map::new();
        let mut total_bytes = 0usize;
        for (file_id, mime_type, read) in images {
            let Ok(response) = read else {
                continue;
            };
            if !(200..300).contains(&response.status) {
                continue;
            }
            let bytes = response.body;
            total_bytes = total_bytes.saturating_add(bytes.len());
            if total_bytes > 64 * 1024 * 1024 {
                break;
            }
            loaded.insert(
                file_id.clone(),
                serde_json::json!({
                    "id": file_id,
                    "mimeType": mime_type,
                    "dataURL": format!("data:{mime_type};base64,{}", base64_ascii(&bytes)),
                    "created": self.now_millis(),
                }),
            );
        }
        let root = document
            .as_object_mut()
            .expect("normalized Excalidraw data is an object");
        // Binary uploads go through project endpoints, so a run's drawing opens
        // for viewing only and never writes the file or its image sidecars.
        if matches!(resource.scope, backend_protocol::WorkspaceScope::Run(_))
            || resource.is_external()
            || resource.workspace_root.is_some()
        {
            root.insert("viewOnly".into(), serde_json::Value::Bool(true));
        }
        let files = root
            .entry("files")
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
        if let Some(files) = files.as_object_mut() {
            for (id, file) in loaded {
                files.insert(id, file);
            }
        }
        serde_json::to_string(&document).unwrap_or(normalized)
    }

    pub(super) fn prepare_excalidraw_save(
        &mut self,
        resource: &FileResourceKey,
        content: String,
    ) -> (String, Vec<ExcalidrawAssetUpload>) {
        let backend_protocol::WorkspaceScope::Project(_) = resource.scope else {
            return (content, Vec::new());
        };
        let Ok(mut document) = serde_json::from_str::<serde_json::Value>(&content) else {
            return (content, Vec::new());
        };
        let Some(root) = document.as_object_mut() else {
            return (content, Vec::new());
        };
        let files = root
            .get("files")
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();
        let mut refs = root
            .get("fileRefs")
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();
        let pending_refs = self
            .pending_excalidraw_asset_uploads
            .values()
            .filter(|upload| &upload.resource == resource)
            .map(|upload| {
                (
                    upload.file_id.clone(),
                    (upload.relative_path.clone(), upload.mime_type.clone()),
                )
            })
            .collect::<HashMap<_, _>>();
        let Some(session) = self.file_excalidraw_sessions.get(resource) else {
            return (content, Vec::new());
        };
        for (id, (path, mime_type)) in &session.uploaded_file_refs {
            refs.insert(
                id.clone(),
                serde_json::json!({ "path": path, "mimeType": mime_type }),
            );
        }
        for (id, (path, mime_type)) in &pending_refs {
            refs.insert(
                id.clone(),
                serde_json::json!({ "path": path, "mimeType": mime_type }),
            );
        }
        let mut uploads = Vec::new();
        let mut retained_files = files.clone();
        for (file_id, file) in files {
            if session.uploaded_file_refs.contains_key(&file_id) {
                retained_files.remove(&file_id);
                continue;
            }
            if !excalidraw_moves_to_sidecar(
                &file_id,
                &refs,
                &session.embedded_at_load,
                pending_refs.contains_key(&file_id),
            ) {
                continue;
            }
            let Some(mime_type) = file
                .get("mimeType")
                .and_then(serde_json::Value::as_str)
                .filter(|mime| mime.starts_with("image/"))
            else {
                continue;
            };
            let Some(data_url) = file.get("dataURL").and_then(serde_json::Value::as_str) else {
                continue;
            };
            let Some(bytes) = decode_image_data_url(data_url, mime_type) else {
                continue;
            };
            if bytes.len() > 32 * 1024 * 1024 {
                continue;
            }
            let safe_id = file_id
                .chars()
                .filter(|character| character.is_ascii_alphanumeric() || *character == '-')
                .take(40)
                .collect::<String>();
            let safe_id = if safe_id.is_empty() {
                "image".to_string()
            } else {
                safe_id
            };
            let path = format!(
                "{}.images/{}-{}.{}",
                resource.relative_path,
                self.now_millis(),
                safe_id,
                image_extension_for_mime(mime_type)
            );
            refs.insert(
                file_id.clone(),
                serde_json::json!({ "path": &path, "mimeType": mime_type }),
            );
            uploads.push(ExcalidrawAssetUpload {
                resource: resource.clone(),
                file_id,
                relative_path: path,
                mime_type: mime_type.to_string(),
                bytes,
            });
        }
        root.insert("files".into(), serde_json::Value::Object(retained_files));
        root.insert("fileRefs".into(), serde_json::Value::Object(refs));
        (
            serde_json::to_string_pretty(&document).unwrap_or(content),
            uploads,
        )
    }

    /// Takes one message a drawing sent, when it arrives: the drawing as it
    /// stands after an edit.
    pub(super) fn apply_drawing_message(
        &mut self,
        resource: FileResourceKey,
        message: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(document) = parse_excalidraw_ipc_document(message) else {
            return;
        };
        if !matches!(resource.scope, backend_protocol::WorkspaceScope::Project(_))
            || resource.is_external()
            || resource.workspace_root.is_some()
        {
            return;
        }
        let (document, uploads) = self.prepare_excalidraw_save(&resource, document);
        for upload in uploads {
            let operation = WorkspaceFileOperation::WriteBinaryFile {
                project_id: match upload.resource.scope {
                    backend_protocol::WorkspaceScope::Project(project_id) => project_id,
                    backend_protocol::WorkspaceScope::Run(_) => continue,
                },
                relative_path: upload.relative_path.clone(),
                bytes: upload.bytes.clone(),
            };
            let id = self.api.request_workspace_file_operation(operation.clone());
            self.pending_workspace_file_operations.insert(id, operation);
            self.pending_excalidraw_asset_uploads.insert(id, upload);
        }
        let changed = self
            .file_editor_sessions
            .get(&resource)
            .is_some_and(|editor| editor.doc().buffer.content() != document);
        if !changed {
            return;
        }
        if let Some(editor) = self.file_editor_sessions.get(&resource) {
            editor
                .input
                .update(cx, |input, cx| input.set_content(document.clone(), cx));
        }
        self.file_editor_changed(resource, document, cx);
    }

    /// Takes one message a file's CodeMirror surface sent, when it arrives.
    pub(super) fn apply_codemirror_message(
        &mut self,
        resource: FileResourceKey,
        surface: CodeMirrorSurface,
        message: String,
        cx: &mut Context<Self>,
    ) {
        let Some(event) = parse_codemirror_ipc_message(message) else {
            return;
        };
        let ready = matches!(event, CodeMirrorIpcEvent::Ready);
        self.codemirror_edit_origin =
            matches!(event, CodeMirrorIpcEvent::Change { .. }).then_some(surface);
        self.apply_codemirror_event(resource, surface, event, cx);
        self.codemirror_edit_origin = None;
        if ready {
            self.apply_pending_file_reveals(cx);
        }
    }

    fn apply_codemirror_event(
        &mut self,
        resource: FileResourceKey,
        surface: CodeMirrorSurface,
        event: CodeMirrorIpcEvent,
        cx: &mut Context<Self>,
    ) {
        let frontmatter_body = surface == CodeMirrorSurface::FrontmatterBody;
        match event {
            CodeMirrorIpcEvent::Change {
                content,
                anchor,
                head,
            } => {
                if frontmatter_body {
                    let byte_range = utf16_range_to_byte_range(&content, anchor, head);
                    if let Some(frontmatter) = self.file_views.frontmatter_editors.get(&resource) {
                        frontmatter.body_input.update(cx, |input, cx| {
                            input.set_content(content.clone(), cx);
                            input.select_byte_range(byte_range, cx);
                        });
                    }
                    self.update_file_frontmatter_body(resource.clone(), content, cx);
                    return;
                }
                let selection = editor_selection_from_utf16(&content, anchor, head);
                let byte_range = utf16_range_to_byte_range(&content, anchor, head);
                if let Some(editor) = self.file_editor_sessions.get(&resource) {
                    editor.input.update(cx, |input, cx| {
                        input.set_content(content.clone(), cx);
                        input.select_byte_range(byte_range, cx);
                    });
                }
                self.file_editor_changed(resource.clone(), content, cx);
                if let Some(editor) = self.file_editor_sessions.get_mut(&resource) {
                    _ = editor.doc().buffer.set_selection(selection);
                }
            }
            CodeMirrorIpcEvent::Selection { anchor, head } => {
                if frontmatter_body {
                    let Some(frontmatter) = self.file_views.frontmatter_editors.get(&resource)
                    else {
                        return;
                    };
                    let content = frontmatter.document.body.clone();
                    let byte_range = utf16_range_to_byte_range(&content, anchor, head);
                    frontmatter
                        .body_input
                        .update(cx, |input, cx| _ = input.select_byte_range(byte_range, cx));
                    return;
                }
                let Some(editor) = self.file_editor_sessions.get_mut(&resource) else {
                    return;
                };
                let content = {
                    let mut document = editor.doc();
                    let content = document.buffer.content();
                    _ = document
                        .buffer
                        .set_selection(editor_selection_from_utf16(&content, anchor, head));
                    content
                };
                let byte_range = utf16_range_to_byte_range(&content, anchor, head);
                editor
                    .input
                    .update(cx, |input, cx| _ = input.select_byte_range(byte_range, cx));
            }
            CodeMirrorIpcEvent::PropertyEdit {
                key,
                operation,
                value,
            } => {
                self.edit_native_frontmatter_property(resource.clone(), key, operation, value, cx);
            }
            CodeMirrorIpcEvent::DocumentTitle { title } => {
                self.commit_markdown_title(resource.clone(), title, cx);
                self.sync_frontmatter_metadata(&resource, cx);
            }
            CodeMirrorIpcEvent::ChangesRequest => self.toggle_file_changes(resource.clone(), cx),
            CodeMirrorIpcEvent::FrontmatterSource => {
                self.file_views.frontmatter_source.insert(resource.clone());
                cx.notify();
            }
            CodeMirrorIpcEvent::FindRequest => {
                self.pending_codemirror_find_requests
                    .insert(resource.clone());
                cx.notify();
            }
            CodeMirrorIpcEvent::SaveRequest => {
                self.save_file_editor_now(resource.clone(), cx);
            }
            CodeMirrorIpcEvent::InternalLink { path } => {
                self.open_editor_internal_link(resource.clone(), path, cx);
            }
            CodeMirrorIpcEvent::EmbedLink { path, embed_type } => {
                if embed_type.as_deref() == Some("note") {
                    self.open_editor_internal_link(resource.clone(), path, cx);
                }
            }
            CodeMirrorIpcEvent::ExternalLink { url } => {
                self.open_external_url(&url, cx);
            }
            CodeMirrorIpcEvent::Ready => {
                if let Some(session) = self.file_codemirror_sessions.get_mut(&resource) {
                    match surface {
                        CodeMirrorSurface::Editor => {
                            session.ready = true;
                            session.sent_change_base = None;
                        }
                        CodeMirrorSurface::FrontmatterBody => {
                            session.frontmatter_ready = true;
                            session.sent_frontmatter_change_base = None;
                        }
                        CodeMirrorSurface::Changes => {
                            if let Some(changes) = &mut session.changes {
                                changes.ready = true;
                            }
                        }
                    }
                }
                if frontmatter_body {
                    self.sync_frontmatter_metadata(&resource, cx);
                }
            }
        }
    }

    /// Moves each editor asked to reveal a line there, once it is ready and
    /// shown.
    // `cx` moves the caret of a native editor, which only native targets have.
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))]
    pub(super) fn apply_pending_file_reveals(&mut self, cx: &mut Context<Self>) {
        let pending = self
            .file_reveal_lines
            .borrow()
            .iter()
            .map(|(resource, line)| (resource.clone(), *line))
            .collect::<Vec<_>>();
        for (resource, line) in pending {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(native) = self.file_native_editors.get(&resource) {
                let column = self
                    .file_reveal_columns
                    .borrow_mut()
                    .remove(&resource)
                    .unwrap_or(1);
                native
                    .view
                    .update(cx, |editor, cx| editor.reveal_position(line, column, cx));
                self.file_reveal_lines.borrow_mut().remove(&resource);
                continue;
            }
            let Some(view) = self
                .active_codemirror_view(&resource)
                .filter(|view| view.is_visible())
            else {
                continue;
            };
            let Some(session) = self.file_codemirror_sessions.get(&resource) else {
                continue;
            };
            let body_only = is_markdown_path(&resource.relative_path)
                && !self.file_views.frontmatter_source.contains(&resource)
                && session.changes.is_none();
            let ready = if body_only {
                session.frontmatter_ready
            } else {
                session.ready
            };
            if !ready {
                continue;
            }
            let content = self
                .file_editor_sessions
                .get(&resource)
                .map(|editor| editor.doc().buffer.content())
                .unwrap_or_else(|| session.initial_content.clone());
            let column = self
                .file_reveal_columns
                .borrow_mut()
                .remove(&resource)
                .unwrap_or(1);
            let offset = editor_reveal_position(&content, line, column, body_only);
            evaluate_codemirror_command(
                &view,
                serde_json::json!({ "name": "selection", "anchor": offset, "head": offset }),
            );
            self.file_reveal_lines.borrow_mut().remove(&resource);
        }
    }

    /// Takes one message a file's preview or viewer sent, when it arrives.
    pub(super) fn apply_html_preview_message(
        &mut self,
        resource: FileResourceKey,
        message: String,
        cx: &mut Context<Self>,
    ) {
        let Some(event) = parse_html_preview_ipc_message(message) else {
            return;
        };
        match &event {
            HtmlPreviewIpcEvent::MediaMetadata {
                width,
                height,
                pages,
            } => {
                let label = if let Some(pages) = pages {
                    self.text(T::FilePdfPages)
                        .replace("{count}", &pages.to_string())
                } else if let (Some(width), Some(height)) = (width, height) {
                    format!("{width} × {height} px")
                } else {
                    return;
                };
                self.file_views.media_metadata.insert(resource, label);
                cx.notify();
                return;
            }
            HtmlPreviewIpcEvent::AnnotateReady => {
                self.sync_preview_annotations(&resource);
                return;
            }
            HtmlPreviewIpcEvent::AnnotateExit => {
                self.set_preview_annotating(resource, false, cx);
                return;
            }
            HtmlPreviewIpcEvent::AnnotateAdd { note, viewport } => {
                self.add_preview_annotation(resource, (**note).clone(), *viewport, cx);
                return;
            }
            HtmlPreviewIpcEvent::Link { .. } | HtmlPreviewIpcEvent::ExitFullscreen => {}
        }
        match resolve_html_preview_link(&event, &resource.relative_path) {
            Some(HtmlPreviewLinkTarget::External(url)) => self.open_external_url(&url, cx),
            Some(HtmlPreviewLinkTarget::File(path)) => {
                self.open_workspace_file(resource.scope, path, cx)
            }
            None => {}
        }
    }

    /// Cache key for the preview URL. An edited document follows its buffer;
    /// a read-only scope follows whatever the backend last reported on disk.
    fn html_preview_revision(&self, resource: &FileResourceKey, cx: &App) -> u64 {
        if let Some(session) = self.file_editor_sessions.get(resource) {
            return session.doc().buffer.revision();
        }
        match self.documents.read(cx).get(resource) {
            Some(FileDocumentState::Ready(file)) => stable_text_hash(
                file.revision
                    .as_deref()
                    .or(file.modified_at.as_deref())
                    .unwrap_or(&file.content),
            ),
            _ => 0,
        }
    }

    /// The server-relative path the preview loads while the backend is
    /// ready; the host resolves it and authorizes the load.
    pub(in crate::shell) fn served_asset_target(
        &self,
        resource: &FileResourceKey,
        cx: &App,
    ) -> Option<String> {
        if !self.backend_ready() {
            return None;
        }
        let scope = match resource.scope {
            backend_protocol::WorkspaceScope::Project(project_id) => {
                backend_protocol::GitScope::Project(project_id)
            }
            backend_protocol::WorkspaceScope::Run(run_id) => {
                backend_protocol::GitScope::Run(run_id)
            }
        };
        // A file outside the scope (a deck in another project, opened from a
        // reply link) is still served by the project folder that holds it, so
        // its relative images and styles load beside it.
        let asset_root = resource.workspace_root.as_deref().or_else(|| {
            resource
                .is_external()
                .then(|| {
                    crate::files_state::containing_asset_root(
                        &resource.relative_path,
                        self.sessions
                            .read(cx)
                            .backend_projects()
                            .iter()
                            .map(|project| project.git_repo_path.as_str()),
                    )
                })
                .flatten()
        });
        let mut path = crate::services::backend::resource_path(|origin| match asset_root {
            Some(root) => backend_protocol::client::workspace_asset_file_url(
                origin,
                root,
                &resource.relative_path,
            ),
            None => backend_protocol::client::scoped_asset_file_url(
                origin,
                scope,
                &resource.relative_path,
            ),
        })?;
        path.push_str(&format!(
            "{}_r={}&_locale={}",
            if path.contains('?') { '&' } else { '?' },
            self.html_preview_revision(resource, cx),
            self.locale().language_tag()
        ));
        Some(path)
    }

    /// The server-relative path of the editor page for `resource`, while the
    /// backend is ready.
    fn served_editor_asset_target(&self, resource: &FileResourceKey) -> Option<String> {
        if !self.backend_ready() || (resource.workspace_root.is_none() && resource.is_external()) {
            return None;
        }
        let scope = match resource.scope {
            backend_protocol::WorkspaceScope::Project(id) => {
                backend_protocol::GitScope::Project(id)
            }
            backend_protocol::WorkspaceScope::Run(id) => backend_protocol::GitScope::Run(id),
        };
        let mut path = crate::services::backend::resource_path(|origin| {
            match resource.workspace_root.as_deref() {
                Some(root) => backend_protocol::client::workspace_asset_file_url(
                    origin,
                    root,
                    &resource.relative_path,
                ),
                None => backend_protocol::client::scoped_editor_asset_file_url(
                    origin,
                    scope,
                    &resource.relative_path,
                ),
            }
        })?;
        path.push_str("?editor_shell=true");
        Some(path)
    }

    pub(super) fn set_html_preview_mode(
        &mut self,
        resource: FileResourceKey,
        preview: bool,
        cx: &mut Context<Self>,
    ) {
        if preview {
            let dirty = self
                .file_editor_sessions
                .get(&resource)
                .is_some_and(|session| session.doc().buffer.is_dirty());
            if dirty {
                self.save_file_editor_now(resource.clone(), cx);
            } else if let Some(native_view) = self.file_native_views.borrow().get(&resource) {
                native_view.command(ui_core::host::SurfaceCommand::Reload);
            }
            self.file_editor_preview.insert(resource);
        } else {
            self.file_editor_preview.remove(&resource);
        }
        cx.notify();
    }

    pub(super) fn refresh_html_preview(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        let dirty = self
            .file_editor_sessions
            .get(&resource)
            .is_some_and(|session| session.doc().buffer.is_dirty());
        if dirty {
            self.save_file_editor_now(resource, cx);
        } else if let Some(native_view) = self.file_native_views.borrow().get(&resource) {
            native_view.command(ui_core::host::SurfaceCommand::Reload);
        }
        cx.notify();
    }

    pub(super) fn handle_file_surface_escape(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if key != "escape" {
            return false;
        }
        if let Some(resource) = self.active_file_resource().filter(|resource| {
            self.file_views
                .annotations
                .get(resource)
                .is_some_and(|state| state.active)
        }) {
            self.set_preview_annotating(resource, false, cx);
        } else if let Some(resource) =
            self.file_views
                .frontmatter_editors
                .iter()
                .find_map(|(resource, session)| {
                    session
                        .title_input
                        .read(cx)
                        .focus_handle()
                        .is_focused(window)
                        .then(|| resource.clone())
                })
        {
            let title = markdown_document_title(&resource.relative_path);
            if let Some(session) = self.file_views.frontmatter_editors.get_mut(&resource) {
                session.title_error = None;
                session
                    .title_input
                    .update(cx, |input, cx| input.set_content(title, cx));
            }
            self.restore_focus(window, cx);
        } else {
            return false;
        }
        cx.notify();
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(super) fn handle_file_editor_shortcut(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(resource) = self.active_file_editor_resource().filter(|resource| {
            self.file_editor_sessions
                .get(resource)
                .is_some_and(|editor| editor.input.read(cx).focus_handle().is_focused(window))
        }) else {
            return false;
        };
        let undo = key == "z" && modifiers.secondary(cx) && !modifiers.alt;
        let redo = (key == "z" && modifiers.secondary(cx) && modifiers.shift)
            || (key == "y" && modifiers.secondary(cx));
        if undo || redo {
            self.undo_file_editor(resource, redo, cx);
        } else if key == "s" && modifiers.secondary(cx) && !modifiers.alt {
            self.save_file_editor_now(resource, cx);
        } else {
            return false;
        }
        window.prevent_default();
        cx.stop_propagation();
        true
    }

    pub(super) fn open_editor_internal_link(
        &mut self,
        resource: FileResourceKey,
        link_path: String,
        _cx: &mut Context<Self>,
    ) {
        if editor_markdown_link_name(&link_path).is_none() {
            return;
        }
        let query = link_path
            .split(['#', '?'])
            .next()
            .unwrap_or_default()
            .trim()
            .replace('\\', "/");
        if query.is_empty() {
            return;
        }
        self.api
            .request_editor_link_search(resource, link_path, query, true);
    }

    pub(super) fn apply_editor_link_search_result(
        &mut self,
        outcome: EditorLinkSearchResult,
        cx: &mut Context<Self>,
    ) {
        let scope = outcome.request.resource.scope;
        let path = match outcome.result {
            Ok(resolved) => match (resolved.root, resolved.relative_path) {
                (Some(root), Some(path))
                    if matches!(scope, backend_protocol::WorkspaceScope::Run(_)) =>
                {
                    format!("{}/{path}", root.trim_end_matches('/'))
                }
                (_, Some(path)) => path,
                _ if !outcome.request.create_on_miss => outcome.request.query.clone(),
                _ if matches!(scope, backend_protocol::WorkspaceScope::Run(_)) => {
                    let name = outcome.request.query.trim_start_matches('/');
                    if name.ends_with(".md") {
                        name.to_string()
                    } else {
                        format!("{name}.md")
                    }
                }
                _ => return,
            },
            Err(error) => {
                self.show_toast(error, true, cx);
                return;
            }
        };
        let run = match scope {
            backend_protocol::WorkspaceScope::Run(run) => Some(run),
            _ => None,
        };
        let (path, run) = self.resolve_conversation_file_target(path, run, cx);
        let scope = run
            .map(backend_protocol::WorkspaceScope::Run)
            .unwrap_or(scope);
        let path = self
            .workspace_store
            .read(cx)
            .trees()
            .get(&scope)
            .and_then(|tree| {
                let WorkspaceTreeState::Ready(tree) = tree else {
                    return None;
                };
                tree.markdown_link_path(&path).filter(|cached| {
                    use unicode_normalization::UnicodeNormalization as _;
                    cached.nfc().collect::<String>().to_lowercase()
                        == path.nfc().collect::<String>().to_lowercase()
                })
            })
            .unwrap_or(path);
        if !outcome.request.create_on_miss {
            let (line, column) = conversation_file_position(&outcome.request.link_path);
            if let (Some(line), Some(resource)) = (line, FileResourceKey::new(scope, path.clone()))
            {
                self.file_reveal_lines
                    .borrow_mut()
                    .insert(resource.clone(), line);
                if let Some(column) = column {
                    self.file_reveal_columns
                        .borrow_mut()
                        .insert(resource, column);
                } else {
                    self.file_reveal_columns.borrow_mut().remove(&resource);
                }
            }
        }
        self.expand_file_tree_to_path(scope, &path, cx);
        self.open_workspace_file(scope, path, cx);
    }

    fn sync_frontmatter_metadata(&self, resource: &FileResourceKey, cx: &App) {
        if let (Some(session), Some(editor)) = (
            self.file_codemirror_sessions.get(resource),
            self.file_editor_sessions.get(resource),
        ) {
            let content = editor.doc().buffer.content();
            evaluate_codemirror_command(
                &session.frontmatter_native_view,
                serde_json::json!({ "name": "set-frontmatter", "value": self.file_frontmatter_metadata(resource, &content, cx) }),
            );
        }
    }

    // `cx` builds and updates the native editor, which only native targets have.
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))]
    pub(super) fn sync_codemirror_content(
        &mut self,
        resource: &FileResourceKey,
        content: &str,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get(resource) {
            native
                .view
                .update(cx, |editor, cx| editor.set_content(content, cx));
        }
        let origin = self.codemirror_edit_origin;
        let metadata = self.file_frontmatter_metadata(resource, content, cx);
        let Some(session) = self.file_codemirror_sessions.get_mut(resource) else {
            return;
        };
        let frontmatter_body = editor_view::FrontmatterDocument::parse(content)
            .body
            .to_string();
        evaluate_codemirror_command(
            &session.frontmatter_native_view,
            serde_json::json!({ "name": "set-frontmatter", "value": metadata }),
        );
        if origin == Some(CodeMirrorSurface::Editor) {
            // The page an edit came from is ahead of this text.
        } else if session.native_view.is_mounted() {
            evaluate_codemirror_command(
                &session.native_view,
                serde_json::json!({ "name": "set-content", "value": content }),
            );
        } else {
            session.initial_content = content.to_string();
        }
        if origin == Some(CodeMirrorSurface::FrontmatterBody) {
            // As above.
        } else if session.frontmatter_native_view.is_mounted() {
            evaluate_codemirror_command(
                &session.frontmatter_native_view,
                serde_json::json!({ "name": "set-content", "value": frontmatter_body }),
            );
        } else {
            session.initial_frontmatter_body = frontmatter_body;
        }
        if let Some(changes) = &mut session.changes {
            if origin == Some(CodeMirrorSurface::Changes) {
                // As above.
            } else if changes.native_view.is_mounted() {
                evaluate_codemirror_command(
                    &changes.native_view,
                    serde_json::json!({ "name": "set-content", "value": content }),
                );
            } else {
                changes.initial_text = content.to_string();
            }
        }
    }

    pub(super) fn active_codemirror_view(
        &self,
        resource: &FileResourceKey,
    ) -> Option<crate::surface_slot::SurfaceSlot> {
        let session = self.file_codemirror_sessions.get(resource)?;
        if let Some(changes) = &session.changes {
            return Some(changes.native_view.clone());
        }
        if is_markdown_path(&resource.relative_path)
            && !self.file_views.frontmatter_source.contains(resource)
        {
            Some(session.frontmatter_native_view.clone())
        } else {
            Some(session.native_view.clone())
        }
    }

    pub(super) fn build_file_frontmatter_property_input(
        resource: FileResourceKey,
        key: String,
        value: String,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        let input = crate::input_chrome::build_text_input(cx, "Value");
        let callback_shell = cx.weak_entity();
        input.update(cx, |input, cx| {
            input.set_content(value, cx);
            input.set_on_change(move |value, _window, cx| {
                let resource = resource.clone();
                let key = key.clone();
                let value = value.to_string();
                let _ = callback_shell.update(cx, |shell, cx| {
                    shell.update_file_frontmatter_property(resource, key, value, cx)
                });
            });
        });
        input
    }

    pub(super) fn ensure_file_frontmatter_editors(&mut self, cx: &mut Context<Self>) {
        let sources = self
            .file_editor_sessions
            .iter()
            .filter(|(resource, editor)| {
                !self.file_uses_large_text_safe_mode(resource, cx)
                    && is_markdown_path(&resource.relative_path)
                    && self
                        .file_views
                        .frontmatter_editors
                        .get(*resource)
                        .is_none_or(|frontmatter| {
                            frontmatter.source_revision != editor.doc().buffer.revision()
                        })
            })
            .map(|(resource, editor)| {
                let document = editor.doc();
                (
                    resource.clone(),
                    document.buffer.content(),
                    document.buffer.revision(),
                )
            })
            .collect::<Vec<_>>();
        for (resource, content, revision) in sources {
            if self
                .file_views
                .frontmatter_editors
                .get(&resource)
                .is_some_and(|frontmatter| frontmatter.source_revision == revision)
            {
                continue;
            }
            let document = editor_view::FrontmatterDocument::parse(&content);
            let title_input = PromptInput::build(cx, self.text(T::FileDocumentTitle));
            let title_shell = cx.weak_entity();
            let title_resource = resource.clone();
            let submit_shell = cx.weak_entity();
            let submit_resource = resource.clone();
            title_input.update(cx, |input, cx| {
                input.set_element_id(
                    format!(
                        "file-document-title-{}",
                        stable_text_hash(&title_resource.relative_path)
                    ),
                    cx,
                );
                input.set_single_line(true);
                input.set_disabled(
                    matches!(
                        title_resource.scope,
                        backend_protocol::WorkspaceScope::Run(_)
                    ) || title_resource.workspace_root.is_some(),
                    cx,
                );
                input.set_min_height(25.0, cx);
                input.set_max_height(32.0, cx);
                input.set_editor_presentation(false, 20.0, 25.0, cx);
                input.set_font_weight(gpui::FontWeight::SEMIBOLD, cx);
                input.set_content(markdown_document_title(&title_resource.relative_path), cx);
                input.set_on_change(move |_title, _window, cx| {
                    let resource = title_resource.clone();
                    let _ = title_shell.update(cx, |shell, cx| {
                        if let Some(session) =
                            shell.file_views.frontmatter_editors.get_mut(&resource)
                        {
                            session.title_error = None;
                            cx.notify();
                        }
                    });
                });
                input.set_on_submit(move |title, _window, cx| {
                    let title = title.to_string();
                    let resource = submit_resource.clone();
                    let _ = submit_shell.update(cx, |shell, cx| {
                        shell.commit_markdown_title(resource, title, cx)
                    });
                });
            });
            let property_inputs = document
                .properties
                .iter()
                .filter(|(_, value)| value.is_editable())
                .map(|(key, value)| {
                    (
                        key.clone(),
                        Self::build_file_frontmatter_property_input(
                            resource.clone(),
                            key.clone(),
                            value.display(),
                            cx,
                        ),
                    )
                })
                .collect();
            let body_input = PromptInput::build(cx, self.ui_label("Start writing…", "ここに入力…"));
            let body_shell = cx.weak_entity();
            let body_resource = resource.clone();
            body_input.update(cx, |input, cx| {
                input.set_element_id(
                    format!(
                        "file-frontmatter-body-{}",
                        stable_text_hash(&body_resource.relative_path)
                    ),
                    cx,
                );
                input.set_max_height(4_096.0, cx);
                if !is_markdown_path(&body_resource.relative_path) {
                    input.set_content(document.body.to_string(), cx);
                }
                input.set_on_change(move |body, _window, cx| {
                    let resource = body_resource.clone();
                    let body = body.to_string();
                    let _ = body_shell.update(cx, |shell, cx| {
                        shell.update_file_frontmatter_body(resource, body, cx)
                    });
                });
            });
            let new_property_input =
                crate::input_chrome::build_text_input(cx, self.text(T::FilePropertyAdd));
            let add_shell = cx.weak_entity();
            let add_resource = resource.clone();
            new_property_input.update(cx, |input, _cx| {
                input.set_on_submit(move |_key, window, cx| {
                    // The input is leased while invoking this handler. Read and
                    // clear its draft only after the input event has returned.
                    let shell = add_shell.clone();
                    let resource = add_resource.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.submit_new_file_frontmatter_property(resource, cx)
                        });
                    });
                });
            });
            self.file_title_focus_out_subscriptions.remove(&resource);
            self.file_views.frontmatter_editors.insert(
                resource,
                FileFrontmatterEditorSession {
                    document,
                    title_input,
                    title_error: None,
                    property_inputs,
                    body_input,
                    new_property_input,
                    source_revision: revision,
                },
            );
        }
    }

    pub(super) fn ensure_file_title_focus_out_subscriptions(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_title_focus_out_subscriptions
            .retain(|resource, _| self.file_views.frontmatter_editors.contains_key(resource));
        let missing = self
            .file_views
            .frontmatter_editors
            .iter()
            .filter(|(resource, _)| {
                !self
                    .file_title_focus_out_subscriptions
                    .contains_key(*resource)
            })
            .map(|(resource, session)| {
                (
                    resource.clone(),
                    session.title_input.clone(),
                    session.new_property_input.clone(),
                )
            })
            .collect::<Vec<_>>();
        for (resource, input, property_input) in missing {
            let focus = input.read(cx).focus_handle();
            let focus_input = input.clone();
            let focus_subscription = cx.on_focus(&focus, window, move |_shell, _window, cx| {
                focus_input.update(cx, |input, cx| input.select_all_content(cx));
            });
            let blur_resource = resource.clone();
            let blur_subscription =
                cx.on_focus_out(&focus, window, move |shell, _event, _window, cx| {
                    let title = shell
                        .file_views
                        .frontmatter_editors
                        .get(&blur_resource)
                        .map(|session| session.title_input.read(cx).content().to_string());
                    if let Some(title) = title {
                        shell.commit_markdown_title(blur_resource.clone(), title, cx);
                    }
                });
            let property_focus = property_input.read(cx).focus_handle();
            let property_resource = resource.clone();
            let property_blur =
                cx.on_focus_out(&property_focus, window, move |_shell, _, window, cx| {
                    let shell = cx.weak_entity();
                    let resource = property_resource.clone();
                    window.defer(cx, move |_, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            if shell.file_views.frontmatter_adding.contains(&resource) {
                                shell.submit_new_file_frontmatter_property(resource, cx);
                            }
                        });
                    });
                });
            self.file_title_focus_out_subscriptions.insert(
                resource,
                vec![focus_subscription, blur_subscription, property_blur],
            );
        }
    }

    pub(super) fn commit_markdown_title(
        &mut self,
        resource: FileResourceKey,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let backend_protocol::WorkspaceScope::Project(project_id) = resource.scope else {
            return;
        };
        let current_title = markdown_document_title(&resource.relative_path);
        let trimmed = value.trim();
        if trimmed.is_empty() {
            let message = self.ui_label("Title is required", "タイトルを入力してください");
            if let Some(session) = self.file_views.frontmatter_editors.get_mut(&resource) {
                session.title_error = Some(message.into());
                session
                    .title_input
                    .update(cx, |input, cx| input.set_content(current_title.clone(), cx));
            }
            cx.notify();
            return;
        }
        let name = markdown_title_file_name(&resource.relative_path, trimmed);
        let name = match crate::files_state::validate_workspace_entry_name(&name) {
            Ok(name) => name.to_string(),
            Err(error) => {
                if let Some(session) = self.file_views.frontmatter_editors.get_mut(&resource) {
                    session.title_error = Some(error.into());
                    session
                        .title_input
                        .update(cx, |input, cx| input.set_content(current_title.clone(), cx));
                }
                cx.notify();
                return;
            }
        };
        let old_name = resource
            .relative_path
            .rsplit('/')
            .next()
            .unwrap_or(&resource.relative_path);
        if name == old_name {
            if let Some(session) = self.file_views.frontmatter_editors.get_mut(&resource) {
                session.title_error = None;
            }
            return;
        }
        let parent = parent_relative_path(&resource.relative_path);
        let siblings = self.workspace_sibling_names(resource.scope, parent, cx);
        if siblings.iter().any(|sibling| sibling == &name) {
            if let Some(session) = self.file_views.frontmatter_editors.get_mut(&resource) {
                session.title_error = Some("A file with that name already exists".into());
                session
                    .title_input
                    .update(cx, |input, cx| input.set_content(current_title.clone(), cx));
            }
            cx.notify();
            return;
        }
        let new_relative_path = crate::files_state::join_relative_path(parent, &name);
        if let Some(session) = self.file_views.frontmatter_editors.get_mut(&resource) {
            session.title_error = None;
        }
        self.request_workspace_file_operation(
            WorkspaceFileOperation::Rename {
                project_id,
                old_relative_path: resource.relative_path,
                new_relative_path,
            },
            cx,
        );
    }

    fn edit_native_frontmatter_property(
        &mut self,
        resource: FileResourceKey,
        key: String,
        operation: String,
        value: serde_json::Value,
        cx: &mut Context<Self>,
    ) {
        if !resource.is_writable() {
            return;
        }
        let today = self.local_now().format("%Y-%m-%d").to_string();
        let Some(session) = self.file_views.frontmatter_editors.get_mut(&resource) else {
            return;
        };
        let changed = match operation.as_str() {
            "add" => session.document.insert_property(key.clone()),
            "remove" => session.document.remove_property(&key),
            "type" => {
                let kind = match value.as_str() {
                    Some("text") => editor_view::PropertyType::Text,
                    Some("number") => editor_view::PropertyType::Number,
                    Some("boolean") => editor_view::PropertyType::Checkbox,
                    Some("date") => editor_view::PropertyType::Date,
                    Some("list") => editor_view::PropertyType::Tags,
                    _ => return,
                };
                let Some(current) = session.document.properties.get(&key) else {
                    return;
                };
                let next = current.convert_to(kind, &today);
                session.document.set_property_value(&key, next)
            }
            "set" => {
                if let Some(values) = value.as_array() {
                    let values = values
                        .iter()
                        .filter(|value| {
                            value.is_string() || value.is_boolean() || value.is_number()
                        })
                        .filter_map(|value| serde_yaml::to_value(value).ok())
                        .collect();
                    session
                        .document
                        .set_property_value(&key, editor_view::FrontmatterValue::ScalarList(values))
                } else {
                    let text = value
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| value.to_string());
                    session.document.set_property_text(&key, &text)
                }
            }
            _ => false,
        };
        if changed {
            self.commit_file_frontmatter(resource, cx);
        }
    }

    pub(super) fn update_file_frontmatter_property(
        &mut self,
        resource: FileResourceKey,
        key: String,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let changed = self
            .file_views
            .frontmatter_editors
            .get_mut(&resource)
            .is_some_and(|frontmatter| frontmatter.document.set_property_text(&key, &value));
        if changed {
            self.commit_file_frontmatter(resource, cx);
        }
    }

    pub(super) fn update_file_frontmatter_body(
        &mut self,
        resource: FileResourceKey,
        body: String,
        cx: &mut Context<Self>,
    ) {
        let changed = self
            .file_views
            .frontmatter_editors
            .get_mut(&resource)
            .is_some_and(|frontmatter| {
                if frontmatter.document.body == body {
                    return false;
                }
                frontmatter.document.body = body.into();
                true
            });
        if changed {
            self.commit_file_frontmatter(resource, cx);
        }
    }

    pub(super) fn add_file_frontmatter_property(
        &mut self,
        resource: FileResourceKey,
        key: String,
        cx: &mut Context<Self>,
    ) {
        let key = key.trim().to_string();
        let inserted = self
            .file_views
            .frontmatter_editors
            .get_mut(&resource)
            .is_some_and(|frontmatter| frontmatter.document.insert_property(key.clone()));
        if !inserted {
            return;
        }
        let input = Self::build_file_frontmatter_property_input(
            resource.clone(),
            key.clone(),
            String::new(),
            cx,
        );
        if let Some(frontmatter) = self.file_views.frontmatter_editors.get_mut(&resource) {
            frontmatter.property_inputs.insert(key, input);
            frontmatter
                .new_property_input
                .update(cx, |input, cx| input.set_content("", cx));
        }
        self.commit_file_frontmatter(resource, cx);
    }

    pub(super) fn submit_new_file_frontmatter_property(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        let key = self
            .file_views
            .frontmatter_editors
            .get(&resource)
            .map(|frontmatter| {
                frontmatter
                    .new_property_input
                    .read(cx)
                    .content()
                    .to_string()
            })
            .unwrap_or_default();
        self.file_views.frontmatter_adding.remove(&resource);
        self.add_file_frontmatter_property(resource, key, cx);
        cx.notify();
    }

    pub(super) fn cancel_new_file_frontmatter_property(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        self.file_views.frontmatter_adding.remove(&resource);
        if let Some(frontmatter) = self.file_views.frontmatter_editors.get(&resource) {
            frontmatter
                .new_property_input
                .update(cx, |input, cx| input.set_content("", cx));
        }
        cx.notify();
    }

    pub(super) fn remove_file_frontmatter_property(
        &mut self,
        resource: FileResourceKey,
        key: String,
        cx: &mut Context<Self>,
    ) {
        let removed = self
            .file_views
            .frontmatter_editors
            .get_mut(&resource)
            .is_some_and(|frontmatter| {
                frontmatter.property_inputs.remove(&key);
                frontmatter.document.remove_property(&key)
            });
        if removed {
            self.commit_file_frontmatter(resource, cx);
        }
    }

    pub(super) fn commit_file_frontmatter(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        let Some(content) = self
            .file_views
            .frontmatter_editors
            .get(&resource)
            .map(|frontmatter| frontmatter.document.combine())
        else {
            return;
        };
        self.file_editor_changed(resource.clone(), content, cx);
        if let Some(revision) = self
            .file_editor_sessions
            .get(&resource)
            .map(|editor| editor.doc().buffer.revision())
        {
            if let Some(frontmatter) = self.file_views.frontmatter_editors.get_mut(&resource) {
                frontmatter.source_revision = revision;
            }
        }
    }

    pub(super) fn ensure_file_csv_editors(&mut self, cx: &mut Context<Self>) {
        let sources = self
            .file_editor_sessions
            .iter()
            .filter_map(|(resource, editor)| {
                if self.file_uses_large_text_safe_mode(resource, cx) {
                    return None;
                }
                let editor_view::DocumentKind::Csv { delimiter } =
                    editor_view::detect_document_kind(&resource.relative_path, false)
                else {
                    return None;
                };
                let document = editor.doc();
                Some((
                    resource.clone(),
                    delimiter,
                    document.buffer.content(),
                    document.buffer.revision(),
                ))
            })
            .collect::<Vec<_>>();
        for (resource, delimiter, content, revision) in sources {
            if let Some(csv) = self.file_views.csv_editors.get_mut(&resource) {
                if csv.source_revision != revision {
                    csv.grid = editor_view::CsvGrid::parse(&content, delimiter);
                    csv.active.0 = csv.active.0.min(csv.grid.rows.len().saturating_sub(1));
                    csv.active.1 = csv.active.1.min(csv.grid.column_count.saturating_sub(1));
                    csv.anchor = csv.active;
                    let value = csv
                        .grid
                        .cell(csv.active.0, csv.active.1)
                        .unwrap_or_default()
                        .to_string();
                    csv.cell_input
                        .update(cx, |input, cx| input.set_content(value, cx));
                    csv.source_revision = revision;
                }
                continue;
            }
            let cell_input =
                crate::input_chrome::build_text_input(cx, self.ui_label("Cell value", "セルの値"));
            let callback_shell = cx.weak_entity();
            let callback_resource = resource.clone();
            cell_input.update(cx, |input, cx| {
                input.set_content(
                    editor_view::CsvGrid::parse(&content, delimiter)
                        .cell(0, 0)
                        .unwrap_or_default()
                        .to_string(),
                    cx,
                );
                input.set_on_change(move |value, _window, cx| {
                    let resource = callback_resource.clone();
                    let value = value.to_string();
                    let _ = callback_shell.update(cx, |shell, cx| {
                        shell.update_file_csv_cell(resource, value, cx)
                    });
                });
            });
            self.file_views.csv_editors.insert(
                resource,
                FileCsvEditorSession {
                    horizontal_scroll: ScrollHandle::new(),
                    grid: editor_view::CsvGrid::parse(&content, delimiter),
                    active: (0, 0),
                    anchor: (0, 0),
                    cell_input,
                    focus: cx.focus_handle(),
                    source_revision: revision,
                },
            );
        }
    }

    pub(super) fn update_file_csv_cell(
        &mut self,
        resource: FileResourceKey,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let changed = self
            .file_views
            .csv_editors
            .get_mut(&resource)
            .is_some_and(|csv| csv.grid.set_cell(csv.active.0, csv.active.1, value));
        if changed {
            self.commit_file_csv_grid(resource, cx);
        }
    }

    pub(super) fn commit_file_csv_grid(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        let Some(content) = self
            .file_views
            .csv_editors
            .get(&resource)
            .map(|csv| csv.grid.serialize())
        else {
            return;
        };
        if let Some(editor) = self.file_editor_sessions.get(&resource) {
            editor
                .input
                .update(cx, |input, cx| input.set_content(content.clone(), cx));
        }
        self.file_editor_changed(resource.clone(), content, cx);
        if let Some(revision) = self
            .file_editor_sessions
            .get(&resource)
            .map(|editor| editor.doc().buffer.revision())
        {
            if let Some(csv) = self.file_views.csv_editors.get_mut(&resource) {
                csv.source_revision = revision;
            }
        }
    }

    pub(super) fn select_file_csv_cell(
        &mut self,
        resource: FileResourceKey,
        row: usize,
        column: usize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(csv) = self.file_views.csv_editors.get_mut(&resource) else {
            return;
        };
        csv.active = (
            row.min(csv.grid.rows.len().saturating_sub(1)),
            column.min(csv.grid.column_count.saturating_sub(1)),
        );
        if !extend {
            csv.anchor = csv.active;
        }
        let value = csv
            .grid
            .cell(csv.active.0, csv.active.1)
            .unwrap_or_default()
            .to_string();
        csv.cell_input
            .update(cx, |input, cx| input.set_content(value, cx));
        if let Some(state) = self.file_views.csv_list_states.borrow().get(&resource) {
            state.scroll_to_reveal_item(csv.active.0);
        }
        super::render::reveal_horizontal_interval(
            &csv.horizontal_scroll,
            48.0 + csv.active.1 as f32 * 168.0,
            168.0,
        );
        csv.focus.focus(window, cx);
        cx.notify();
    }

    pub(super) fn mutate_file_csv_grid(
        &mut self,
        resource: FileResourceKey,
        mutation: FileCsvMutation,
        cx: &mut Context<Self>,
    ) {
        let Some(csv) = self.file_views.csv_editors.get_mut(&resource) else {
            return;
        };
        match mutation {
            FileCsvMutation::AddRow => csv.grid.add_row(Some(csv.active.0 + 1)),
            FileCsvMutation::AddColumn => csv.grid.add_column(Some(csv.active.1 + 1)),
            FileCsvMutation::DeleteRow => {
                csv.grid.delete_row(csv.active.0);
                csv.active.0 = csv.active.0.min(csv.grid.rows.len().saturating_sub(1));
            }
            FileCsvMutation::DeleteColumn => {
                csv.grid.delete_column(csv.active.1);
                csv.active.1 = csv.active.1.min(csv.grid.column_count.saturating_sub(1));
            }
        }
        csv.anchor = csv.active;
        self.commit_file_csv_grid(resource, cx);
    }

    pub(super) fn handle_file_csv_key_down(
        &mut self,
        resource: FileResourceKey,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = event.keystroke.key.to_lowercase();
        let modifiers = event.keystroke.modifiers;
        let Some(csv) = self.file_views.csv_editors.get(&resource) else {
            return;
        };
        let (row, column) = csv.active;
        let last_row = csv.grid.rows.len().saturating_sub(1);
        let last_column = csv.grid.column_count.saturating_sub(1);
        let next = match key.as_str() {
            "up" | "arrowup" => Some((row.saturating_sub(1), column)),
            "down" | "arrowdown" => Some(((row + 1).min(last_row), column)),
            "left" | "arrowleft" => Some((row, column.saturating_sub(1))),
            "right" | "arrowright" => Some((row, (column + 1).min(last_column))),
            "tab" if modifiers.shift => Some((row, column.saturating_sub(1))),
            "tab" => Some((row, (column + 1).min(last_column))),
            _ => None,
        };
        if let Some((next_row, next_column)) = next {
            self.select_file_csv_cell(resource, next_row, next_column, modifiers.shift, window, cx);
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if matches!(key.as_str(), "enter" | "f2") {
            if let Some(csv) = self.file_views.csv_editors.get(&resource) {
                csv.cell_input.read(cx).focus_handle().focus(window, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        let copying = modifiers.secondary(cx) && key == "c";
        let cutting = modifiers.secondary(cx) && key == "x";
        if copying || cutting {
            if let Some(csv) = self.file_views.csv_editors.get(&resource) {
                cx.write_to_clipboard(ClipboardItem::new_string(
                    csv.grid.selected_tsv(csv.anchor, csv.active),
                ));
            }
            if cutting {
                self.clear_file_csv_selection(resource, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if modifiers.secondary(cx) && key == "v" {
            let block = cx
                .read_from_clipboard()
                .and_then(|item| item.text())
                .map(|text| parse_csv_clipboard_block(&text));
            if let (Some(block), Some(csv)) =
                (block, self.file_views.csv_editors.get_mut(&resource))
            {
                csv.grid.write_block(row, column, &block);
                csv.anchor = (row, column);
                csv.active = (
                    row + block.len().saturating_sub(1),
                    column
                        + block
                            .iter()
                            .map(Vec::len)
                            .max()
                            .unwrap_or(1)
                            .saturating_sub(1),
                );
                self.commit_file_csv_grid(resource, cx);
            }
            window.prevent_default();
            cx.stop_propagation();
            return;
        }
        if modifiers.secondary(cx) && key == "a" {
            if let Some(csv) = self.file_views.csv_editors.get_mut(&resource) {
                csv.anchor = (0, 0);
                csv.active = (last_row, last_column);
            }
            window.prevent_default();
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if matches!(key.as_str(), "delete" | "backspace") && !modifiers.modified() {
            self.clear_file_csv_selection(resource, cx);
            window.prevent_default();
            cx.stop_propagation();
        }
    }

    pub(super) fn clear_file_csv_selection(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        let Some(csv) = self.file_views.csv_editors.get_mut(&resource) else {
            return;
        };
        let min_row = csv.anchor.0.min(csv.active.0);
        let max_row = csv.anchor.0.max(csv.active.0);
        let min_column = csv.anchor.1.min(csv.active.1);
        let max_column = csv.anchor.1.max(csv.active.1);
        for row in min_row..=max_row {
            for column in min_column..=max_column {
                csv.grid.set_cell(row, column, String::new());
            }
        }
        self.commit_file_csv_grid(resource, cx);
    }

    pub(super) fn file_editor_changed(
        &mut self,
        resource: FileResourceKey,
        content: String,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.file_editor_sessions.get_mut(&resource) else {
            return;
        };
        if is_markdown_path(&resource.relative_path) {
            session.doc().buffer.adopt_native_text(&content);
            let revision = session.doc().buffer.revision();
            let document = editor_view::FrontmatterDocument::parse(&content);
            if let Some(frontmatter) = self.file_views.frontmatter_editors.get_mut(&resource) {
                if frontmatter.document.properties == document.properties
                    && frontmatter.document.had_frontmatter == document.had_frontmatter
                {
                    frontmatter.document = document;
                    frontmatter.source_revision = revision;
                }
            }
            self.ensure_file_frontmatter_editors(cx);
        } else {
            session.doc().buffer.replace_all(&content);
        }
        self.sync_file_editor_tab_dirty(&resource);
        if let Some(query) = self
            .file_editor_finds
            .get(&resource)
            .filter(|find| find.open)
            .map(|find| find.input.read(cx).content().to_string())
        {
            self.update_file_editor_find_internal(resource.clone(), query, false, cx);
        }
        if self.active_file_resource().as_ref() == Some(&resource) {
            self.schedule_file_editor_autosave(&resource, cx);
        } else {
            self.save_file_editor_now(resource.clone(), cx);
        }
        if self.file_views.frontmatter_source.contains(&resource) {
            self.ensure_file_frontmatter_editors(cx);
        }
        let content = self
            .file_editor_sessions
            .get(&resource)
            .map(|session| session.doc().buffer.content());
        if let Some(content) = content {
            self.sync_codemirror_content(&resource, &content, cx);
        }
        cx.notify();
    }

    /// Records an edit and, when it is the first unsaved one, arms the save.
    pub(super) fn schedule_file_editor_autosave(
        &mut self,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        let now = self.now_millis();
        let Some(due) = self
            .file_editor_sessions
            .get(resource)
            .and_then(|session| session.doc().on_edit(now))
        else {
            return;
        };
        let resource = resource.clone();
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(due.saturating_sub(now)))
                .await;
            shell
                .update(cx, |shell, cx| {
                    shell.poll_file_editor_autosave(resource, cx);
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn undo_file_editor(
        &mut self,
        resource: FileResourceKey,
        redo: bool,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get(&resource) {
            native.view.update(cx, |editor, cx| editor.undo(redo, cx));
            return;
        }
        if let Some(native_view) = self
            .active_codemirror_view(&resource)
            .filter(|native_view| native_view.is_mounted())
        {
            evaluate_codemirror_command(
                &native_view,
                serde_json::json!({ "name": if redo { "redo" } else { "undo" } }),
            );
            return;
        }
        let Some(session) = self.file_editor_sessions.get_mut(&resource) else {
            return;
        };
        let changed = if redo {
            session.doc().buffer.redo()
        } else {
            session.doc().buffer.undo()
        };
        if !changed {
            return;
        }
        let content = session.doc().buffer.content();
        session
            .input
            .update(cx, |input, cx| input.set_content(content.clone(), cx));
        self.ensure_file_csv_editors(cx);
        self.ensure_file_frontmatter_editors(cx);
        self.sync_codemirror_content(&resource, &content, cx);
        self.sync_file_editor_tab_dirty(&resource);
        self.schedule_file_editor_autosave(&resource, cx);
        cx.notify();
    }

    pub(super) fn sync_file_editor_tab_dirty(&mut self, resource: &FileResourceKey) {
        let dirty = self
            .file_editor_sessions
            .get(resource)
            .is_some_and(|session| session.doc().buffer.is_dirty());
        let tabs = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| {
                let TabKind::File { path, task_run_id } = &tab.kind else {
                    return None;
                };
                self.file_resource(path, *task_run_id)
                    .filter(|candidate| candidate == resource)
                    .map(|_| tab.id)
            })
            .collect::<Vec<_>>();
        for tab_id in tabs {
            self.workspace.layout.patch_tab(
                tab_id,
                TabPatch {
                    dirty: Some(dirty),
                    ..TabPatch::default()
                },
            );
        }
    }

    /// The armed save's timer fired: save if the deadline has passed.
    pub(super) fn poll_file_editor_autosave(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        let now = self.now_millis();
        let due = self
            .file_editor_sessions
            .get(&resource)
            .is_some_and(|session| session.doc().save_due(now));
        if due {
            self.save_file_editor_now(resource, cx);
        }
    }

    /// Asks for the document's current text to be saved. Its writer follows
    /// a write already on its way with this one.
    pub(super) fn save_file_editor_now(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.file_editor_sessions.get(&resource) {
            self.api.save_document(&session.document);
            cx.notify();
        }
    }

    /// Leaving a file writes it without waiting for the save delay. Every way
    /// out (another tab, closing the tab) ends in a frame with a new active tab.
    pub(super) fn save_file_left_behind(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.workspace.layout.active_tab() {
            if matches!(tab.kind, TabKind::Session { .. }) {
                self.last_used_composer_tab = Some(tab.id);
            }
        }
        let active = self.active_file_resource();
        if active == self.last_active_file_resource {
            return;
        }
        for find in self.file_editor_finds.values_mut() {
            find.open = false;
        }
        if let Some(left) = std::mem::replace(&mut self.last_active_file_resource, active) {
            self.file_views.annotations.remove(&left);
            self.sync_preview_annotations(&left);
            if is_image_path(&left.relative_path) {
                self.file_media_viewers.remove(&left);
            }
            self.save_file_editor_now(left, cx);
        }
    }

    /// Start saving every edited file now rather than after the autosave
    /// delay, as the reference flushes its editors before its page unloads.
    /// A file whose earlier save is still in flight is written again with
    /// its newest text right after it.
    pub(super) fn save_unsaved_file_edits(&mut self, cx: &mut Context<Self>) {
        let edited = self
            .file_editor_sessions
            .iter()
            .filter(|(_, session)| session.doc().buffer.is_dirty())
            .map(|(resource, _)| resource.clone())
            .collect::<Vec<_>>();
        for resource in edited {
            self.save_file_editor_now(resource, cx);
        }
    }

    pub(super) fn active_file_resource(&self) -> Option<FileResourceKey> {
        let TabKind::File { path, task_run_id } = &self.workspace.layout.active_tab()?.kind else {
            return None;
        };
        self.file_resource(path, *task_run_id)
    }

    pub(super) fn active_file_editor_resource(&self) -> Option<FileResourceKey> {
        self.active_file_resource()
            .filter(|resource| self.file_editor_sessions.contains_key(resource))
    }

    pub(super) fn open_file_editor_find(
        &mut self,
        resource: FileResourceKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.file_editor_finds.contains_key(&resource) {
            let input = crate::input_chrome::build_text_input(
                cx,
                self.ui_label("Find in file", "ファイル内を検索"),
            );
            let change_shell = cx.weak_entity();
            let change_resource = resource.clone();
            let submit_shell = cx.weak_entity();
            let submit_resource = resource.clone();
            input.update(cx, |input, _cx| {
                input.set_on_change(move |query, _window, cx| {
                    let query = query.to_string();
                    let resource = change_resource.clone();
                    let _ = change_shell.update(cx, |shell, cx| {
                        shell.update_file_editor_find(resource, query, cx)
                    });
                });
                input.set_on_submit(move |_query, _window, cx| {
                    let resource = submit_resource.clone();
                    let _ = submit_shell
                        .update(cx, |shell, cx| shell.step_file_editor_find(resource, 1, cx));
                });
            });
            self.file_editor_finds.insert(
                resource.clone(),
                FileEditorFindSession {
                    open: true,
                    input: input.clone(),
                    model: editor_view::FindModel::default(),
                },
            );
        }
        if let Some(find) = self.file_editor_finds.get_mut(&resource) {
            find.open = true;
            find.input.read(cx).focus_handle().focus(window, cx);
        }
        let query = self
            .file_editor_finds
            .get(&resource)
            .map(|find| find.input.read(cx).content().to_string());
        if let Some(query) = query {
            self.update_file_editor_find(resource.clone(), query, cx);
        }
        cx.notify();
    }

    pub(super) fn update_file_editor_find(
        &mut self,
        resource: FileResourceKey,
        query: String,
        cx: &mut Context<Self>,
    ) {
        self.update_file_editor_find_internal(resource, query, true, cx);
    }

    fn update_file_editor_find_internal(
        &mut self,
        resource: FileResourceKey,
        query: String,
        select: bool,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get(&resource) {
            let active = self
                .file_editor_finds
                .get(&resource)
                .and_then(|find| find.model.active_index());
            let (matches, active) = native.view.update(cx, |editor, cx| {
                editor.find(&query, active, select, cx);
                editor.find_matches()
            });
            if let Some(find) = self.file_editor_finds.get_mut(&resource) {
                find.model.adopt_matches(query.trim(), matches, active);
            }
            cx.notify();
            return;
        }
        let frontmatter_mode = is_markdown_path(&resource.relative_path)
            && !self.file_views.frontmatter_source.contains(&resource);
        let full_content = || {
            self.file_editor_sessions
                .get(&resource)
                .map(|session| session.doc().buffer.content())
                .or_else(|| match self.documents.read(cx).get(&resource) {
                    Some(FileDocumentState::Ready(file)) => Some(file.content.clone()),
                    _ => None,
                })
        };
        let content = if frontmatter_mode {
            self.file_views
                .frontmatter_editors
                .get(&resource)
                .map(|frontmatter| frontmatter.document.body.to_string())
                .or_else(|| {
                    full_content().map(|content| {
                        editor_view::FrontmatterDocument::parse(&content)
                            .body
                            .to_string()
                    })
                })
        } else {
            full_content()
        };
        let Some(content) = content else { return };
        let active = {
            let Some(find) = self.file_editor_finds.get_mut(&resource) else {
                return;
            };
            find.model.update(&content, query.trim(), false);
            find.model.active_match().cloned()
        };
        if let Some(range) = active.filter(|_| select && !self.has_native_editor(&resource)) {
            if frontmatter_mode {
                if let Some(frontmatter) = self.file_views.frontmatter_editors.get(&resource) {
                    frontmatter
                        .body_input
                        .update(cx, |input, cx| _ = input.select_byte_range(range, cx));
                }
            } else if let Some(editor) = self.file_editor_sessions.get(&resource) {
                editor
                    .input
                    .update(cx, |input, cx| _ = input.select_byte_range(range, cx));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get(&resource) {
            let active = self
                .file_editor_finds
                .get(&resource)
                .and_then(|find| find.model.active_index());
            native
                .view
                .update(cx, |editor, cx| editor.find(&query, active, select, cx));
        }
        if let Some(native_view) = self.active_codemirror_view(&resource) {
            evaluate_codemirror_command(
                &native_view,
                serde_json::json!({ "name": "find", "value": query }),
            );
        }
        cx.notify();
    }

    pub(super) fn step_file_editor_find(
        &mut self,
        resource: FileResourceKey,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get(&resource) {
            let (matches, active) = native.view.update(cx, |editor, cx| {
                editor.flush_find(cx);
                editor.find_matches()
            });
            if let Some(find) = self.file_editor_finds.get_mut(&resource) {
                let query = find.input.read(cx).content().trim().to_owned();
                find.model.adopt_matches(&query, matches, active);
            }
        }
        let frontmatter_mode = is_markdown_path(&resource.relative_path)
            && !self.file_views.frontmatter_source.contains(&resource);
        let range = self.file_editor_finds.get_mut(&resource).and_then(|find| {
            if delta < 0 {
                find.model.previous_match()
            } else {
                find.model.next_match()
            }
            .cloned()
        });
        if let Some(range) = range {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(native) = self.file_native_editors.get(&resource) {
                let query = self
                    .file_editor_finds
                    .get(&resource)
                    .map(|find| find.input.read(cx).content().to_string())
                    .unwrap_or_default();
                let active = self
                    .file_editor_finds
                    .get(&resource)
                    .and_then(|find| find.model.active_index());
                native
                    .view
                    .update(cx, |editor, cx| editor.find(&query, active, true, cx));
            }
            if frontmatter_mode {
                if let Some(frontmatter) = self.file_views.frontmatter_editors.get(&resource) {
                    frontmatter
                        .body_input
                        .update(cx, |input, cx| _ = input.select_byte_range(range, cx));
                }
            } else if let Some(editor) = self.file_editor_sessions.get(&resource) {
                editor
                    .input
                    .update(cx, |input, cx| _ = input.select_byte_range(range, cx));
            }
        }
        if let Some(native_view) = self.active_codemirror_view(&resource) {
            evaluate_codemirror_command(
                &native_view,
                serde_json::json!({
                    "name": if delta < 0 { "find-previous" } else { "find-next" },
                }),
            );
        }
        cx.notify();
    }

    pub(super) fn close_file_editor_find(
        &mut self,
        resource: FileResourceKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(find) = self.file_editor_finds.get_mut(&resource) {
            find.open = false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get(&resource) {
            native.view.update(cx, |editor, cx| {
                editor.find("", None, false, cx);
                editor.focus_handle(cx).focus(window, cx);
            });
            cx.notify();
            return;
        }
        let native_view = self
            .active_codemirror_view(&resource)
            .filter(|view| view.is_mounted());
        if let Some(native_view) = native_view.as_ref() {
            evaluate_codemirror_command(native_view, serde_json::json!({ "name": "clear-find" }));
            _ = native_view.focus(&self.surface_mount, window, cx);
            evaluate_codemirror_command(native_view, serde_json::json!({ "name": "focus" }));
        }
        if native_view.is_none() {
            if let Some(editor) = self.file_editor_sessions.get(&resource) {
                editor.input.read(cx).focus_handle().focus(window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn apply_file_editor_markdown_command(
        &mut self,
        resource: FileResourceKey,
        command: editor_view::MarkdownCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get(&resource) {
            native.view.update(cx, |editor, cx| {
                editor.format(command, cx);
                editor.focus_handle(cx).focus(window, cx);
            });
            return;
        }
        if let Some(session) = self
            .file_codemirror_sessions
            .get(&resource)
            .filter(|session| session.native_view.is_mounted())
        {
            let value = match command {
                editor_view::MarkdownCommand::Bold => "bold",
                editor_view::MarkdownCommand::Italic => "italic",
                editor_view::MarkdownCommand::Highlight => "highlight",
                editor_view::MarkdownCommand::InlineCode => "code",
                editor_view::MarkdownCommand::Link => "link",
                editor_view::MarkdownCommand::BulletList => "bullet",
                editor_view::MarkdownCommand::NumberedList => "numbered",
                editor_view::MarkdownCommand::TaskList => "task",
                editor_view::MarkdownCommand::Quote => "quote",
            };
            evaluate_codemirror_command(
                &session.native_view,
                serde_json::json!({ "name": "format", "value": value }),
            );
            _ = session.native_view.focus(&self.surface_mount, window, cx);
            return;
        }
        let Some(editor) = self.file_editor_sessions.get(&resource) else {
            return;
        };
        let (content, selection) = {
            let input = editor.input.read(cx);
            (input.content().to_string(), input.selected_byte_range())
        };
        let Some(edit) = editor_view::apply_markdown_command(&content, selection, command) else {
            return;
        };
        editor.input.update(cx, |input, cx| {
            input.set_content(edit.content.clone(), cx);
            input.select_byte_range(edit.selection, cx);
            input.focus_handle().focus(window, cx);
        });
        self.file_editor_changed(resource, edit.content, cx);
    }

    pub(super) fn active_server_project_id(&self) -> Option<backend_protocol::ProjectId> {
        self.workspace
            .active_project()
            .and_then(|project| project.server_project_id)
    }

    pub(super) fn schedule_file_search(&mut self, query: String, cx: &mut Context<Self>) {
        self.file_search_debounce_generation = self.file_search_debounce_generation.wrapping_add(1);
        let generation = self.file_search_debounce_generation;
        if query.trim().is_empty() {
            self.run_file_search(query, cx);
            return;
        }
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            shell
                .update(cx, |shell, cx| {
                    if shell.file_search_debounce_generation == generation {
                        shell.run_file_search(query, cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    /// React to a new query: reset the suggestion list and search again.
    pub(super) fn file_search_query_changed(&mut self, query: String, cx: &mut Context<Self>) {
        self.file_search_selected_suggestion = None;
        self.file_search_dismissed_suggestion_query = None;
        self.schedule_file_search_suggestions(query.clone(), cx);
        self.schedule_file_search(query, cx);
    }

    /// Replace the query from code (a chosen suggestion, the clear button)
    /// and keep typing in the box.
    pub(super) fn set_file_search_query(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_search_input
            .update(cx, |input, cx| input.set_content(query.clone(), cx));
        self.file_search_input
            .read(cx)
            .focus_handle()
            .focus(window, cx);
        self.file_search_query_changed(query, cx);
    }

    /// Keep the folder list in step with a trailing `path:` operand.
    fn schedule_file_search_suggestions(&mut self, query: String, cx: &mut Context<Self>) {
        self.file_search_suggestion_debounce_generation = self
            .file_search_suggestion_debounce_generation
            .wrapping_add(1);
        let generation = self.file_search_suggestion_debounce_generation;
        let Some(partial) = folder_request(&query).map(str::to_string) else {
            return;
        };
        let Some(project_id) = self.active_server_project_id() else {
            return;
        };
        if self
            .workspace_store
            .read(cx)
            .project_folder_suggestions()
            .get(&project_id)
            .is_some_and(|folders| folders.partial == partial)
        {
            return;
        }
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            shell
                .update(cx, |shell, _cx| {
                    if shell.file_search_suggestion_debounce_generation == generation {
                        shell
                            .api
                            .request_project_folder_suggestions(project_id, partial);
                    }
                })
                .ok();
        })
        .detach();
    }

    /// The suggestion list for `query`, empty once dismissed with Escape.
    pub(super) fn file_search_suggestions(&self, query: &str, cx: &App) -> Vec<SearchSuggestion> {
        if self.file_search_dismissed_suggestion_query.as_deref() == Some(query) {
            return Vec::new();
        }
        let folders = self.active_server_project_id().and_then(|project_id| {
            self.workspace_store
                .read(cx)
                .project_folder_suggestions()
                .get(&project_id)
        });
        search_suggestions(query, folders, &self.file_search_history)
    }

    pub(super) fn choose_file_search_suggestion(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.file_search_input.read(cx).content().to_string();
        let items = self.file_search_suggestions(&query, cx);
        if let Some(next) = items
            .get(index)
            .and_then(|suggestion| apply_search_suggestion(&query, suggestion))
        {
            self.set_file_search_query(next, window, cx);
        }
    }

    /// The query Enter produces by choosing the selected suggestion, or
    /// `None` when the list is empty and Enter should run the search.
    pub(super) fn selected_file_search_completion(&self, query: &str, cx: &App) -> Option<String> {
        let items = self.file_search_suggestions(query, cx);
        effective_selection(&items, self.file_search_selected_suggestion)
            .and_then(|index| apply_search_suggestion(query, &items[index]))
    }

    /// Arrow keys and Escape on the open suggestion list. Returns whether the
    /// list consumed the key.
    pub(super) fn handle_file_search_popup_key(
        &mut self,
        key: &str,
        query: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let items = self.file_search_suggestions(query, cx);
        if items.is_empty() {
            return false;
        }
        let selected = effective_selection(&items, self.file_search_selected_suggestion);
        match key {
            "up" | "down" => {
                let delta = if key == "up" { -1 } else { 1 };
                self.file_search_selected_suggestion = step_selection(&items, selected, delta);
                if let Some(index) = self.file_search_selected_suggestion {
                    self.file_search_suggestion_scroll.scroll_to_item(index);
                }
                cx.notify();
                true
            }
            "escape" => {
                self.file_search_dismissed_suggestion_query = Some(query.to_string());
                cx.notify();
                true
            }
            _ => false,
        }
    }

    pub(super) fn run_file_search(&mut self, query: String, cx: &mut Context<Self>) {
        let Some(project_id) = self.active_server_project_id() else {
            return;
        };
        self.file_search_collapsed.clear();
        self.api.request_project_search(
            project_id,
            query,
            self.file_search_match_case,
            self.file_search_sort,
        );
        cx.notify();
    }

    pub(super) fn rerun_file_search(&mut self, cx: &mut Context<Self>) {
        let query = self.file_search_input.read(cx).content().to_string();
        self.file_search_debounce_generation = self.file_search_debounce_generation.wrapping_add(1);
        self.run_file_search(query, cx);
    }

    pub(super) fn commit_file_search_history(&mut self, query: &str) {
        let next = crate::files_state::push_search_history(&self.file_search_history, query);
        if next == self.file_search_history {
            return;
        }
        self.file_search_history = next;
        let value = serde_json::to_value(&self.file_search_history)
            .expect("file search history is serializable");
        self.draft_ui_state
            .insert(crate::files_state::SEARCH_HISTORY_KEY.into(), value.clone());
        self.api
            .set_ui_value(crate::files_state::SEARCH_HISTORY_KEY.into(), Some(value));
    }

    pub(super) fn clear_file_search_history(&mut self) {
        if self.file_search_history.is_empty() {
            return;
        }
        self.file_search_history.clear();
        self.draft_ui_state
            .remove(crate::files_state::SEARCH_HISTORY_KEY);
        self.api
            .set_ui_value(crate::files_state::SEARCH_HISTORY_KEY.into(), None);
    }

    pub(super) fn open_project_search_result(
        &mut self,
        project_id: backend_protocol::ProjectId,
        path: String,
        line: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let scope = backend_protocol::WorkspaceScope::Project(project_id);
        if let (Some(line), Some(resource)) = (line, FileResourceKey::new(scope, path.clone())) {
            self.file_reveal_columns.borrow_mut().remove(&resource);
            self.file_reveal_lines.borrow_mut().insert(resource, line);
        }
        let query = self.file_search_input.read(cx).content().to_string();
        self.commit_file_search_history(&query);
        self.open_workspace_file(scope, path, cx);
    }

    pub(super) fn ensure_active_workspace_tree(&self, force: bool, cx: &App) {
        let Some(scope) = self.active_workspace_scope(cx) else {
            return;
        };
        // Runs on every UI feed tick while the file panel is open: asking for a
        // tree the shell already holds would republish it and wake the feed
        // again. Only a scope without local state needs the service.
        self.api.sync_workspace_tree_subscription(Some(scope));
        if !force && self.workspace_store.read(cx).trees().contains_key(&scope) {
            self.hydrate_expanded_file_tree_directories(cx);
            return;
        }
        self.api.request_workspace_tree(scope, None, force);
    }

    pub(super) fn hydrate_expanded_file_tree_directories(&self, cx: &App) {
        for (scope, state) in self.workspace_store.read(cx).trees() {
            if let WorkspaceTreeState::Ready(tree) = state {
                let expanded = self
                    .file_tree_expanded
                    .get(scope)
                    .unwrap_or_else(|| empty_string_set());
                for path in tree.unhydrated_expanded_directories(expanded) {
                    self.api.request_workspace_tree(*scope, Some(path), false);
                }
            }
        }
    }

    pub(super) fn workspace_sibling_names(
        &self,
        scope: backend_protocol::WorkspaceScope,
        parent: &str,
        cx: &App,
    ) -> Vec<String> {
        self.workspace_store
            .read(cx)
            .trees()
            .get(&scope)
            .and_then(|state| match state {
                WorkspaceTreeState::Ready(tree) => Some(if parent.is_empty() {
                    tree.roots
                        .iter()
                        .map(|node| node.entry.name.clone())
                        .collect()
                } else {
                    tree.node(parent)
                        .map(|node| {
                            node.children
                                .iter()
                                .map(|child| child.entry.name.clone())
                                .collect()
                        })
                        .unwrap_or_default()
                }),
                WorkspaceTreeState::NotLoaded
                | WorkspaceTreeState::Loading
                | WorkspaceTreeState::Failed(_) => None,
            })
            .unwrap_or_default()
    }

    pub(super) fn selected_workspace_parent(
        &self,
        scope: backend_protocol::WorkspaceScope,
        cx: &App,
    ) -> String {
        let Some((selected_scope, selected_path)) = &self.file_tree_selected else {
            return String::new();
        };
        if *selected_scope != scope || Path::new(selected_path).is_absolute() {
            return String::new();
        }
        self.workspace_store
            .read(cx)
            .trees()
            .get(&scope)
            .and_then(|state| match state {
                WorkspaceTreeState::Ready(tree) => tree.node(selected_path),
                _ => None,
            })
            .filter(|node| node.is_directory())
            .map_or_else(
                || parent_relative_path(selected_path).to_string(),
                |_| selected_path.clone(),
            )
    }

    pub(super) fn request_workspace_file_operation(
        &mut self,
        operation: WorkspaceFileOperation,
        cx: &mut Context<Self>,
    ) {
        let id = self.api.request_workspace_file_operation(operation.clone());
        self.pending_workspace_file_operations.insert(id, operation);
        cx.notify();
    }

    pub(super) fn create_workspace_file(
        &mut self,
        project_id: backend_protocol::ProjectId,
        parent: &str,
        kind: NewFileKind,
        cx: &mut Context<Self>,
    ) {
        let scope = backend_protocol::WorkspaceScope::Project(project_id);
        let name =
            default_new_entry_name(self.workspace_sibling_names(scope, parent, cx), Some(kind));
        let relative_path = crate::files_state::join_relative_path(parent, &name);
        self.request_workspace_file_operation(
            WorkspaceFileOperation::CreateFile {
                project_id,
                relative_path,
                content: initial_file_content(kind, parent),
            },
            cx,
        );
    }

    pub(super) fn create_workspace_directory(
        &mut self,
        project_id: backend_protocol::ProjectId,
        parent: &str,
        cx: &mut Context<Self>,
    ) {
        let scope = backend_protocol::WorkspaceScope::Project(project_id);
        let name = default_new_entry_name(self.workspace_sibling_names(scope, parent, cx), None);
        self.request_workspace_file_operation(
            WorkspaceFileOperation::CreateDirectory {
                project_id,
                relative_path: crate::files_state::join_relative_path(parent, &name),
            },
            cx,
        );
    }

    pub(super) fn duplicate_workspace_entry(
        &mut self,
        project_id: backend_protocol::ProjectId,
        relative_path: String,
        is_file: bool,
        cx: &mut Context<Self>,
    ) {
        let parent = parent_relative_path(&relative_path);
        let siblings = self.workspace_sibling_names(
            backend_protocol::WorkspaceScope::Project(project_id),
            parent,
            cx,
        );
        let dest_relative_path = duplicate_entry_path(&relative_path, &siblings, is_file);
        self.request_workspace_file_operation(
            WorkspaceFileOperation::Copy {
                project_id,
                source_relative_path: relative_path,
                dest_relative_path,
            },
            cx,
        );
    }

    pub(super) fn hover_file_tree_directory(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        path: &str,
        inside: bool,
        cx: &mut Context<Self>,
    ) {
        if !inside {
            if self
                .file_tree_drag_hover
                .as_ref()
                .is_some_and(|(hover_scope, hover_path, _)| {
                    *hover_scope == scope && hover_path == path
                })
            {
                self.file_tree_drag_hover = None;
            }
            return;
        }
        let expanded = if path.is_empty() {
            !self.file_tree_collapsed_roots.contains(&scope)
        } else {
            self.file_tree_expanded
                .get(&scope)
                .is_some_and(|expanded| expanded.contains(path))
        };
        if expanded
            || self
                .file_tree_drag_hover
                .as_ref()
                .is_some_and(|(hover_scope, hover_path, _)| {
                    *hover_scope == scope && hover_path == path
                })
        {
            return;
        }
        let path = path.to_string();
        let started = ShellHost::now(cx);
        self.file_tree_drag_hover = Some((scope, path.clone(), started));
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(600))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if crate::files_state::file_tree_hover_should_expand(
                    shell.file_tree_drag_hover.as_ref(),
                    scope,
                    &path,
                    started,
                    ShellHost::now(cx),
                    cx.has_active_drag(),
                ) {
                    shell.file_tree_drag_hover = None;
                    shell.toggle_file_tree_directory(scope, path, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn drop_workspace_entry(
        &mut self,
        drag: &FileTreeDrag,
        target_path: &str,
        target_is_directory: bool,
        copy: bool,
        cx: &mut Context<Self>,
    ) {
        if drag.reference_only {
            return;
        }
        if Path::new(target_path).is_absolute() {
            self.show_toast(
                self.locale().text(M::FileTreeCrossRootMove).into(),
                true,
                cx,
            );
            return;
        }
        let backend_protocol::WorkspaceScope::Project(project_id) = drag.scope else {
            return;
        };
        let target_parent = if target_is_directory {
            target_path.trim_matches('/')
        } else {
            parent_relative_path(target_path)
        };
        let paths = normalize_file_operation_paths(
            &drag
                .entries
                .iter()
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>(),
        );
        let mut siblings = self.workspace_sibling_names(drag.scope, target_parent, cx);
        let mut operations = Vec::new();
        for source in paths {
            let directory = drag
                .entries
                .iter()
                .find(|(path, _)| *path == source)
                .is_some_and(|(_, directory)| *directory);
            match plan_internal_file_drop(
                &source,
                directory,
                target_path,
                target_is_directory,
                &siblings,
                if copy {
                    InternalFileDropMode::Copy
                } else {
                    InternalFileDropMode::Move
                },
            ) {
                Ok(Some(destination)) => {
                    siblings.push(
                        destination
                            .rsplit('/')
                            .next()
                            .unwrap_or(&destination)
                            .to_string(),
                    );
                    operations.push(if copy {
                        WorkspaceFileOperation::Copy {
                            project_id,
                            source_relative_path: source,
                            dest_relative_path: destination,
                        }
                    } else {
                        WorkspaceFileOperation::Rename {
                            project_id,
                            old_relative_path: source,
                            new_relative_path: destination,
                        }
                    });
                }
                Ok(None) => {}
                Err(error) => {
                    self.show_toast(error.into(), true, cx);
                    return;
                }
            }
        }
        self.file_tree_expanded
            .entry(drag.scope)
            .or_default()
            .insert(target_parent.into());
        self.persist_file_tree_expansion(drag.scope, cx);
        for operation in operations {
            self.request_workspace_file_operation(operation, cx);
        }
    }

    /// Imports files and folders dropped from outside the app into
    /// `target_parent`: the host grants the dropped paths, then the import
    /// copies what they hold.
    pub(super) fn import_external_files(
        &mut self,
        project_id: backend_protocol::ProjectId,
        target_parent: &str,
        local_paths: &[PathBuf],
        cx: &mut Context<Self>,
    ) {
        let granted = self.host.grant_paths(
            local_paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        );
        let target_parent = target_parent.trim_matches('/').to_owned();
        cx.spawn(async move |shell, cx| {
            let result = granted.await;
            let _ = shell.update(cx, |shell, cx| match result {
                Ok(entries) => shell.import_granted_files(project_id, &target_parent, entries, cx),
                Err(error) => shell.show_toast(error.to_string(), true, cx),
            });
        })
        .detach();
    }

    fn import_granted_files(
        &mut self,
        project_id: backend_protocol::ProjectId,
        target_parent: &str,
        entries: Vec<ui_core::host::FileEntry>,
        cx: &mut Context<Self>,
    ) {
        let scope = backend_protocol::WorkspaceScope::Project(project_id);
        let mut occupied = self
            .workspace_sibling_names(scope, target_parent, cx)
            .into_iter()
            .collect::<HashSet<_>>();
        let files = entries
            .into_iter()
            .map(|entry| {
                let name = unique_external_file_name(&entry.file.name, &mut occupied);
                ExternalImportFile {
                    file: entry,
                    dest_relative_path: crate::files_state::join_relative_path(
                        target_parent,
                        &name,
                    ),
                }
            })
            .collect::<Vec<_>>();
        if files.is_empty() {
            return;
        }
        if !target_parent.is_empty() {
            self.file_tree_expanded
                .entry(scope)
                .or_default()
                .insert(target_parent.to_string());
            self.persist_file_tree_expansion(scope, cx);
        }
        self.request_workspace_file_operation(
            WorkspaceFileOperation::ImportExternalFiles { project_id, files },
            cx,
        );
    }

    pub(super) fn ensure_created_entry_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((project_id, path)) = self.pending_created_entry_rename.clone() else {
            return;
        };
        let scope = backend_protocol::WorkspaceScope::Project(project_id);
        if self.workspace_store.read(cx).trees().get(&scope).is_some_and(
            |state| matches!(state, WorkspaceTreeState::Ready(tree) if tree.node(&path).is_some()),
        ) {
            self.pending_created_entry_rename = None;
            self.begin_workspace_file_rename(project_id, path, window, cx);
        }
    }

    pub(super) fn begin_workspace_file_rename(
        &mut self,
        project_id: backend_protocol::ProjectId,
        old_relative_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope = backend_protocol::WorkspaceScope::Project(project_id);
        self.reveal_file_tree_path(scope, &old_relative_path, cx);
        let directory = self
            .workspace_store
            .read(cx)
            .trees()
            .get(&scope)
            .and_then(|state| match state {
                WorkspaceTreeState::Ready(tree) => tree.node(&old_relative_path),
                _ => None,
            })
            .is_some_and(|node| node.is_directory());
        let initial_name = old_relative_path
            .rsplit('/')
            .next()
            .unwrap_or(&old_relative_path)
            .to_string();
        let selection = crate::files_state::file_tree_rename_selection(&initial_name, directory);
        let input = PromptInput::build(cx, self.locale().text(M::FileTreeRename));
        let submit_shell = cx.weak_entity();
        input.update(cx, |input, cx| {
            input.set_single_line(true);
            input.set_submit_on_plain_enter(true);
            input.set_min_height(20.0, cx);
            input.set_max_height(24.0, cx);
            input.set_editor_presentation(false, 11.5, 20.0, cx);
            input.set_content(initial_name, cx);
            input.select_byte_range(selection, cx);
            input.set_on_submit(move |value, _window, cx| {
                let value = value.to_string();
                let _ = submit_shell.update(cx, |shell, cx| {
                    shell.submit_workspace_file_rename(value, cx)
                });
            });
        });
        let focus = input.read(cx).focus_handle();
        self.file_tree_rename_blur =
            Some(
                cx.on_focus_out(&focus, window, |shell, _event, _window, cx| {
                    let now = ShellHost::now(cx);
                    let value = shell
                        .pending_file_rename
                        .as_ref()
                        .filter(|pending| {
                            now.saturating_duration_since(pending.started_at)
                                >= Duration::from_millis(200)
                        })
                        .map(|pending| pending.input.read(cx).content().to_string());
                    if let Some(value) = value {
                        shell.submit_workspace_file_rename(value, cx);
                    }
                }),
            );
        self.pending_file_rename = Some(PendingFileRename {
            project_id,
            old_relative_path,
            input: input.clone(),
            started_at: ShellHost::now(cx),
            error: None,
        });
        window.defer(cx, move |window, cx| {
            input.read(cx).focus_handle().focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn submit_workspace_file_rename(&mut self, value: String, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_file_rename.clone() else {
            return;
        };
        let name = match crate::files_state::validate_workspace_entry_name(&value) {
            Ok(name) => name.to_string(),
            Err(error) => {
                if let Some(pending) = self.pending_file_rename.as_mut() {
                    pending.error = Some(error.into());
                }
                cx.notify();
                return;
            }
        };
        let old_name = pending
            .old_relative_path
            .rsplit('/')
            .next()
            .unwrap_or(&pending.old_relative_path);
        let directory = self
            .workspace_store
            .read(cx)
            .trees()
            .get(&backend_protocol::WorkspaceScope::Project(
                pending.project_id,
            ))
            .and_then(|state| match state {
                WorkspaceTreeState::Ready(tree) => tree.node(&pending.old_relative_path),
                _ => None,
            })
            .is_some_and(|node| node.is_directory());
        let name = crate::files_state::file_tree_rename_name(old_name, directory, &name);
        if name == old_name {
            self.pending_file_rename = None;
            cx.notify();
            return;
        }
        let parent = parent_relative_path(&pending.old_relative_path);
        let siblings = self.workspace_sibling_names(
            backend_protocol::WorkspaceScope::Project(pending.project_id),
            parent,
            cx,
        );
        if siblings.iter().any(|sibling| sibling == &name) {
            if let Some(pending) = self.pending_file_rename.as_mut() {
                pending.error = Some("A file with that name already exists".into());
            }
            cx.notify();
            return;
        }
        let new_relative_path = crate::files_state::join_relative_path(parent, &name);
        self.pending_file_rename = None;
        self.request_workspace_file_operation(
            WorkspaceFileOperation::Rename {
                project_id: pending.project_id,
                old_relative_path: pending.old_relative_path,
                new_relative_path,
            },
            cx,
        );
    }

    pub(super) fn apply_file_tree_menu_action(
        &mut self,
        menu: FileTreeContextMenu,
        action: FileTreeMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_tree_context_menu = None;
        let operation_paths = normalize_file_operation_paths(&menu.operation_paths);
        let parent = if menu.is_directory {
            menu.relative_path.clone()
        } else {
            parent_relative_path(&menu.relative_path).to_string()
        };
        match action {
            FileTreeMenuAction::NewFile(kind) => {
                if let backend_protocol::WorkspaceScope::Project(project_id) = menu.scope {
                    self.create_workspace_file(project_id, &parent, kind, cx);
                }
            }
            FileTreeMenuAction::NewFolder => {
                if let backend_protocol::WorkspaceScope::Project(project_id) = menu.scope {
                    self.create_workspace_directory(project_id, &parent, cx);
                }
            }
            FileTreeMenuAction::Rename => {
                if let backend_protocol::WorkspaceScope::Project(project_id) = menu.scope {
                    self.begin_workspace_file_rename(project_id, menu.relative_path, window, cx);
                }
            }
            FileTreeMenuAction::Duplicate => {
                if let backend_protocol::WorkspaceScope::Project(project_id) = menu.scope {
                    self.duplicate_workspace_entry(
                        project_id,
                        menu.relative_path,
                        !menu.is_directory,
                        cx,
                    );
                }
            }
            FileTreeMenuAction::AddFolder => {
                if let backend_protocol::WorkspaceScope::Project(id) = menu.scope {
                    self.attach_workspace_folder(id, cx);
                }
            }
            FileTreeMenuAction::RemoveRoot => {
                if let backend_protocol::WorkspaceScope::Project(id) = menu.scope {
                    if let Some(roots) = self.file_tree_attached_roots.get_mut(&id) {
                        roots.retain(|root| root.absolute_path != menu.relative_path);
                    }
                    self.persist_attached_workspace_roots(id);
                    cx.notify();
                }
            }
            FileTreeMenuAction::Move => {
                if let backend_protocol::WorkspaceScope::Project(project_id) = menu.scope {
                    self.begin_workspace_file_move(project_id, operation_paths, window, cx);
                }
            }
            FileTreeMenuAction::CopyRelativePath => {
                cx.write_to_clipboard(ClipboardItem::new_string(menu.relative_path));
                self.show_toast(
                    self.ui_label("Relative path copied", "相対パスをコピーしました")
                        .into(),
                    false,
                    cx,
                );
            }
            FileTreeMenuAction::CopyFullPath => match menu.scope {
                backend_protocol::WorkspaceScope::Project(project_id) => {
                    if let Some(root) = self
                        .sessions
                        .read(cx)
                        .backend_projects()
                        .iter()
                        .find(|project| project.id == project_id)
                        .map(|project| project.git_repo_path.as_str())
                    {
                        let path = Path::new(root).join(menu.relative_path);
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            path.to_string_lossy().to_string(),
                        ));
                        self.show_toast(
                            self.ui_label("Absolute path copied", "絶対パスをコピーしました")
                                .into(),
                            false,
                            cx,
                        );
                    }
                }
                backend_protocol::WorkspaceScope::Run(run_id) => {
                    self.request_workspace_file_operation(
                        WorkspaceFileOperation::ResolveRunAbsolutePath {
                            run_id,
                            relative_path: menu.relative_path,
                        },
                        cx,
                    );
                }
            },
            FileTreeMenuAction::Reveal => {
                if let backend_protocol::WorkspaceScope::Project(_) = menu.scope {
                    if Path::new(&menu.relative_path).is_absolute() {
                        cx.reveal_path(Path::new(&menu.relative_path));
                    } else if let Some(root) = self.file_tree_project_path(menu.scope, cx) {
                        cx.reveal_path(&Path::new(root).join(&menu.relative_path));
                    }
                } else {
                    self.request_workspace_file_operation(
                        WorkspaceFileOperation::Reveal {
                            scope: menu.scope,
                            relative_path: menu.relative_path,
                        },
                        cx,
                    );
                }
            }
            FileTreeMenuAction::Delete => {
                if let backend_protocol::WorkspaceScope::Project(project_id) = menu.scope {
                    self.pending_file_delete = Some(PendingFileDelete {
                        project_id,
                        relative_paths: operation_paths,
                    });
                    self.confirmation_focus = ConfirmationButton::Cancel;
                    cx.notify();
                }
            }
        }
    }

    pub(super) fn begin_workspace_file_move(
        &mut self,
        project_id: backend_protocol::ProjectId,
        relative_paths: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if relative_paths.is_empty() {
            return;
        }
        let search_input =
            crate::input_chrome::build_text_input(cx, self.text(T::MoveItemsSearchPlaceholder));
        let shell = cx.weak_entity();
        search_input.update(cx, |input, _cx| {
            input.set_on_change(move |_value, _window, cx| {
                let _ = shell.update(cx, |_shell, cx| cx.notify());
            });
        });
        self.pending_file_move = Some(PendingFileMove {
            project_id,
            relative_paths,
            search_input: search_input.clone(),
            target_parent: String::new(),
            error: None,
        });
        window.defer(cx, move |window, cx| {
            search_input.read(cx).focus_handle().focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn file_move_destinations(
        &self,
        pending: &PendingFileMove,
        cx: &App,
    ) -> Vec<(String, String, usize)> {
        fn push_folders(
            nodes: &[crate::files_state::FileTreeNode],
            depth: usize,
            selected: &[String],
            destinations: &mut Vec<(String, String, usize)>,
        ) {
            for node in nodes {
                if !node.is_directory() {
                    continue;
                }
                let path = node.entry.relative_path.trim_matches('/');
                let invalid = selected.iter().any(|selected_path| {
                    path == selected_path
                        || path
                            .strip_prefix(selected_path)
                            .is_some_and(|suffix| suffix.starts_with('/'))
                });
                if !invalid {
                    destinations.push((path.to_string(), node.entry.name.clone(), depth));
                }
                push_folders(&node.children, depth + 1, selected, destinations);
            }
        }

        let scope = backend_protocol::WorkspaceScope::Project(pending.project_id);
        let Some(WorkspaceTreeState::Ready(tree)) =
            self.workspace_store.read(cx).trees().get(&scope)
        else {
            return Vec::new();
        };
        let mut destinations = vec![(String::new(), self.text(T::MoveItemsProjectRoot).into(), 0)];
        push_folders(&tree.roots, 1, &pending.relative_paths, &mut destinations);
        let query = pending
            .search_input
            .read(cx)
            .content()
            .trim()
            .to_lowercase();
        if query.is_empty() {
            return destinations;
        }
        destinations
            .into_iter()
            .filter(|(path, label, _)| {
                label.to_lowercase().contains(&query) || path.to_lowercase().contains(&query)
            })
            .collect()
    }

    pub(super) fn select_file_move_destination(&mut self, path: String, cx: &mut Context<Self>) {
        if let Some(pending) = self.pending_file_move.as_mut() {
            pending.target_parent = path;
            pending.error = None;
            cx.notify();
        }
    }

    pub(super) fn dismiss_file_move(&mut self, cx: &mut Context<Self>) {
        self.pending_file_move = None;
        cx.notify();
    }

    pub(super) fn confirm_file_move(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_file_move.clone() else {
            return;
        };
        let scope = backend_protocol::WorkspaceScope::Project(pending.project_id);
        let destinations = self.file_move_destinations(&pending, cx);
        let locale = self.locale();
        if destinations.is_empty() {
            if let Some(current) = self.pending_file_move.as_mut() {
                current.error = Some(locale.original_text(T::MoveItemsNoFolders).into());
            }
            cx.notify();
            return;
        }
        let target_parent = if destinations
            .iter()
            .any(|(path, _, _)| path == &pending.target_parent)
        {
            pending.target_parent.trim_matches('/').to_string()
        } else {
            destinations
                .first()
                .map(|(path, _, _)| path.clone())
                .unwrap_or_default()
        };
        let sources = self
            .workspace_store
            .read(cx)
            .trees()
            .get(&scope)
            .and_then(|state| match state {
                WorkspaceTreeState::Ready(tree) => Some(
                    pending
                        .relative_paths
                        .iter()
                        .filter_map(|path| {
                            tree.node(path)
                                .map(|node| (path.clone(), node.is_directory()))
                        })
                        .collect::<Vec<_>>(),
                ),
                _ => None,
            })
            .unwrap_or_default();
        if sources.is_empty() {
            if let Some(current) = self.pending_file_move.as_mut() {
                current.error = Some(locale.original_text(T::MoveItemsGenericError).into());
            }
            cx.notify();
            return;
        }

        let mut siblings = self.workspace_sibling_names(scope, &target_parent, cx);
        let mut operations = Vec::new();
        for (source, is_directory) in sources {
            match plan_internal_file_drop(
                &source,
                is_directory,
                &target_parent,
                true,
                &siblings,
                InternalFileDropMode::Move,
            ) {
                Ok(Some(destination)) => {
                    if let Some(name) = destination.rsplit('/').next() {
                        siblings.push(name.to_string());
                    }
                    operations.push((source, destination));
                }
                Ok(None) => {}
                Err(error) => {
                    if let Some(current) = self.pending_file_move.as_mut() {
                        current.error = Some(error.into());
                    }
                    cx.notify();
                    return;
                }
            }
        }
        if !target_parent.is_empty() {
            self.file_tree_expanded
                .entry(scope)
                .or_default()
                .insert(target_parent);
            self.persist_file_tree_expansion(scope, cx);
        }
        self.pending_file_move = None;
        for (old_relative_path, new_relative_path) in operations {
            self.request_workspace_file_operation(
                WorkspaceFileOperation::Rename {
                    project_id: pending.project_id,
                    old_relative_path,
                    new_relative_path,
                },
                cx,
            );
        }
        cx.notify();
    }

    /// Shows what a document's write did. The document's session already
    /// recorded it, and its writer has gone on to any newer save asked for;
    /// the window only updates what it shows.
    pub(super) fn apply_document_write_result(
        &mut self,
        write: crate::services::DocumentWriteResult,
        cx: &mut Context<Self>,
    ) {
        let resource = write.resource;
        self.sync_file_editor_tab_dirty(&resource);
        match &write.result {
            Ok(disk_revision) => {
                // The pages already hold what was just written.
                if let Some(codemirror) = self.file_codemirror_sessions.get_mut(&resource) {
                    codemirror
                        .source_external_revision
                        .clone_from(disk_revision);
                }
                self.documents.update(cx, |documents, cx| {
                    documents.record_written(&resource, &write.content, disk_revision.clone(), cx)
                });
                if is_html_path(&resource.relative_path)
                    && self.file_editor_preview.contains(&resource)
                {
                    if let Some(native_view) = self.file_native_views.borrow().get(&resource) {
                        native_view.command(ui_core::host::SurfaceCommand::Reload);
                    }
                }
            }
            // The file moved under us: read it, and the merge schedules the
            // next save.
            Err(error) if error.contains("file revision conflict") => {
                self.api.refresh_file_document(resource.clone());
            }
            Err(error) => self.show_lasting_toast(
                {
                    let advice = save_failure_advice(self.locale());
                    if self.locale() == Locale::Ja {
                        format!(
                            "「{}」を保存できませんでした（{error}）。{SAVE_FAILURE_ADVICE}",
                            resource.relative_path,
                            SAVE_FAILURE_ADVICE = advice
                        )
                    } else {
                        format!(
                            "Failed to save file “{}”: {error}. {SAVE_FAILURE_ADVICE}",
                            resource.relative_path,
                            SAVE_FAILURE_ADVICE = advice
                        )
                    }
                },
                cx,
            ),
        }
        let git_scope = match resource.scope {
            backend_protocol::WorkspaceScope::Project(project_id) => {
                backend_protocol::GitScope::Project(project_id)
            }
            backend_protocol::WorkspaceScope::Run(run_id) => {
                backend_protocol::GitScope::Run(run_id)
            }
        };
        self.api
            .request_review_refresh(git_scope, crate::review_state::RefreshTrigger::Background);
        self.sync_frontmatter_metadata(&resource, cx);
        // A document whose last view closed while it saved goes now.
        self.release_unused_documents(cx);
        cx.notify();
    }

    pub(super) fn apply_workspace_file_operation_result(
        &mut self,
        outcome: WorkspaceFileOperationResult,
        cx: &mut Context<Self>,
    ) {
        let request_id = outcome.request.id;
        let cbase_new_note = self.pending_cbase_new_notes.remove(&request_id);
        self.pending_workspace_file_operations.remove(&request_id);
        let operation = outcome.request.operation;
        if let WorkspaceFileOperation::WriteBinaryFile { project_id, .. } = &operation {
            let succeeded = outcome.result.is_ok();
            self.reconcile_excalidraw_asset_upload(request_id, succeeded, cx);
            match outcome.result {
                Ok(_) => {
                    self.api.request_review_refresh(
                        backend_protocol::GitScope::Project(*project_id),
                        crate::review_state::RefreshTrigger::Background,
                    );
                }
                Err(error) => {
                    self.show_toast(
                        if self.locale() == Locale::Ja {
                            format!("画像をアップロードできませんでした（{error}）")
                        } else {
                            format!("Image upload failed: {error}")
                        },
                        true,
                        cx,
                    );
                }
            }
            cx.notify();
            return;
        }
        match outcome.result {
            Ok(output) => {
                let scope = operation.scope();
                self.reconcile_successful_workspace_file_operation(&operation, cx);
                if !matches!(
                    operation,
                    WorkspaceFileOperation::Reveal { .. }
                        | WorkspaceFileOperation::ResolveRunAbsolutePath { .. }
                ) {
                    self.api.request_workspace_tree(scope, None, true);
                    if let backend_protocol::WorkspaceScope::Project(project_id) = scope {
                        self.api.request_review_refresh(
                            backend_protocol::GitScope::Project(project_id),
                            crate::review_state::RefreshTrigger::Background,
                        );
                    }
                }
                if let Some(text) = output {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
                if let Some(resource) = cbase_new_note {
                    self.open_workspace_file(resource.scope, resource.relative_path, cx);
                }
                self.show_toast(operation.success_label().into(), false, cx);
            }
            Err(error) => {
                if matches!(
                    operation,
                    WorkspaceFileOperation::ImportExternalFiles { .. }
                ) {
                    self.api
                        .request_workspace_tree(operation.scope(), None, true);
                }
                self.show_toast(
                    format!("{} failed: {error}", operation.success_label()),
                    true,
                    cx,
                );
            }
        }
    }

    pub(super) fn reconcile_excalidraw_asset_upload(
        &mut self,
        request_id: Uuid,
        succeeded: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(upload) = self.pending_excalidraw_asset_uploads.remove(&request_id) else {
            return;
        };
        if succeeded {
            if let Some(session) = self.file_excalidraw_sessions.get_mut(&upload.resource) {
                session.uploaded_file_refs.insert(
                    upload.file_id.clone(),
                    (upload.relative_path.clone(), upload.mime_type.clone()),
                );
            }
        }
        let Some(editor) = self.file_editor_sessions.get(&upload.resource) else {
            return;
        };
        let current = editor.doc().buffer.content();
        let Some(updated) = settled_excalidraw_asset_document(&current, &upload, succeeded) else {
            return;
        };
        if current == updated {
            return;
        }
        editor
            .input
            .update(cx, |input, cx| input.set_content(updated.clone(), cx));
        self.file_editor_changed(upload.resource, updated, cx);
    }

    pub(super) fn reconcile_successful_workspace_file_operation(
        &mut self,
        operation: &WorkspaceFileOperation,
        cx: &mut Context<Self>,
    ) {
        match operation {
            WorkspaceFileOperation::WriteBinaryFile { .. } => {}
            WorkspaceFileOperation::CreateFile {
                project_id,
                relative_path,
                ..
            }
            | WorkspaceFileOperation::CreateDirectory {
                project_id,
                relative_path,
            } => {
                self.pending_created_entry_rename = Some((*project_id, relative_path.clone()));
                self.reveal_file_tree_path(
                    backend_protocol::WorkspaceScope::Project(*project_id),
                    relative_path,
                    cx,
                );
            }
            WorkspaceFileOperation::Copy {
                project_id,
                dest_relative_path,
                ..
            } => {
                self.reveal_file_tree_path(
                    backend_protocol::WorkspaceScope::Project(*project_id),
                    dest_relative_path,
                    cx,
                );
            }
            WorkspaceFileOperation::Rename {
                project_id,
                old_relative_path,
                new_relative_path,
            } => {
                let scope = backend_protocol::WorkspaceScope::Project(*project_id);
                let old_prefix = format!("{}/", old_relative_path.trim_end_matches('/'));
                let remap = |path: &str| {
                    if path == old_relative_path {
                        Some(new_relative_path.clone())
                    } else {
                        path.strip_prefix(&old_prefix).map(|suffix| {
                            crate::files_state::join_relative_path(new_relative_path, suffix)
                        })
                    }
                };
                let tabs = self
                    .workspace
                    .layout
                    .tabs()
                    .into_iter()
                    .filter_map(|tab| match &tab.kind {
                        TabKind::File {
                            path,
                            task_run_id: None,
                        } => remap(path).map(|path| (tab.id, path)),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                for (tab_id, path) in tabs {
                    let kind = TabKind::File {
                        path,
                        task_run_id: None,
                    };
                    // A renamed file carries its new name into the tab label.
                    self.workspace
                        .layout
                        .set_tab_title(tab_id, kind.default_title());
                    self.workspace.layout.set_tab_kind(tab_id, kind);
                }
                if let Some((selected_scope, selected_path)) = &mut self.file_tree_selected {
                    if *selected_scope == scope {
                        if let Some(path) = remap(selected_path) {
                            *selected_path = path;
                        }
                    }
                }
                if let Some(selected_paths) = self.file_tree_selected_paths.get_mut(&scope) {
                    for selected_path in selected_paths.iter_mut() {
                        if let Some(path) = remap(selected_path) {
                            *selected_path = path;
                        }
                    }
                }
                if let Some((anchor_scope, anchor_path)) = &mut self.file_tree_selection_anchor {
                    if *anchor_scope == scope {
                        if let Some(path) = remap(anchor_path) {
                            *anchor_path = path;
                        }
                    }
                }
                if let Some(expanded) = self.file_tree_expanded.get_mut(&scope) {
                    *expanded = expanded
                        .iter()
                        .map(|path| remap(path).unwrap_or_else(|| path.clone()))
                        .collect();
                    self.persist_file_tree_expansion(scope, cx);
                }
                self.documents.update(cx, |documents, cx| {
                    documents.retain(
                        |resource| {
                            resource.scope != scope || remap(&resource.relative_path).is_none()
                        },
                        cx,
                    )
                });
                self.persist_workspace_ui();
            }
            WorkspaceFileOperation::Delete {
                project_id,
                relative_path,
            } => {
                let scope = backend_protocol::WorkspaceScope::Project(*project_id);
                let prefix = format!("{}/", relative_path.trim_end_matches('/'));
                let deleted = |path: &str| path == relative_path || path.starts_with(&prefix);
                let tabs = self
                    .workspace
                    .layout
                    .tabs()
                    .into_iter()
                    .filter_map(|tab| match &tab.kind {
                        TabKind::File {
                            path,
                            task_run_id: None,
                        } if deleted(path) => Some(tab.id),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                for tab_id in tabs {
                    self.close_tab(tab_id, cx);
                }
                self.documents.update(cx, |documents, cx| {
                    documents.retain(
                        |resource| resource.scope != scope || !deleted(&resource.relative_path),
                        cx,
                    )
                });
                if self
                    .file_tree_selected
                    .as_ref()
                    .is_some_and(|(selected_scope, path)| *selected_scope == scope && deleted(path))
                {
                    self.file_tree_selected = None;
                }
                if let Some(selected_paths) = self.file_tree_selected_paths.get_mut(&scope) {
                    selected_paths.retain(|path| !deleted(path));
                }
                if self
                    .file_tree_selection_anchor
                    .as_ref()
                    .is_some_and(|(anchor_scope, path)| *anchor_scope == scope && deleted(path))
                {
                    self.file_tree_selection_anchor = None;
                }
                if let Some(expanded) = self.file_tree_expanded.get_mut(&scope) {
                    expanded.retain(|path| !deleted(path));
                    self.persist_file_tree_expansion(scope, cx);
                }
            }
            WorkspaceFileOperation::ImportExternalFiles { project_id, files } => {
                if let Some(last) = files.last() {
                    self.reveal_file_tree_path(
                        backend_protocol::WorkspaceScope::Project(*project_id),
                        &last.dest_relative_path,
                        cx,
                    );
                }
            }
            WorkspaceFileOperation::Reveal { .. }
            | WorkspaceFileOperation::ResolveRunAbsolutePath { .. } => {}
        }
    }

    pub(super) fn changed_file_tree(
        &self,
        scope: backend_protocol::WorkspaceScope,
    ) -> Option<Rc<WorkspaceTree>> {
        let backend_protocol::WorkspaceScope::Run(run_id) = scope else {
            return None;
        };
        if self.file_tree_run_all.contains(&run_id) {
            return None;
        }
        Some(self.changed_file_trees.get(scope))
    }

    pub(super) fn sync_changed_file_trees(&mut self, cx: &App) {
        let scopes = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match tab.kind {
                TabKind::Session {
                    run_id: Some(run_id),
                    ..
                }
                | TabKind::File {
                    task_run_id: Some(run_id),
                    ..
                }
                | TabKind::Gallery {
                    task_run_id: Some(run_id),
                }
                | TabKind::Diff { run_id } => Some(run_id),
                _ => self.selected_run_id_for_tab(tab.id, cx),
            })
            .collect::<HashSet<_>>();
        for run_id in scopes {
            let scope = backend_protocol::WorkspaceScope::Run(run_id);
            let Some(tree) = self.changed_file_tree(scope) else {
                continue;
            };
            let paths = tree
                .visible_rows(&tree.directory_paths())
                .into_iter()
                .map(|row| row.relative_path)
                .collect::<Vec<_>>();
            if self.file_tree_changed_paths.get(&run_id) != Some(&paths) {
                self.file_tree_expanded
                    .entry(scope)
                    .or_default()
                    .extend(tree.directory_paths());
                self.file_tree_changed_paths.insert(run_id, paths);
                if let Some(state) = self.file_tree_list_states.borrow().get(&scope) {
                    state.reset(
                        tree.visible_rows(
                            self.file_tree_expanded
                                .get(&scope)
                                .unwrap_or_else(|| empty_string_set()),
                        )
                        .len(),
                    );
                }
            }
        }
    }

    pub(super) fn file_tree_rows(
        &self,
        scope: backend_protocol::WorkspaceScope,
        cx: &App,
    ) -> Arc<Vec<VisibleFileRow>> {
        let expanded = self.file_tree_expanded.get(&scope);
        if let Some(tree) = self.changed_file_tree(scope) {
            return self.file_tree_rows_cache.project(
                &tree,
                0,
                expanded.unwrap_or_else(|| empty_string_set()),
                None,
            );
        }
        let Some(WorkspaceTreeState::Ready(tree)) =
            self.workspace_store.read(cx).trees().get(&scope)
        else {
            return Arc::default();
        };
        let collapsed = self.file_tree_collapsed_roots.contains(&scope);
        let name = self
            .file_tree_project_path(scope, cx)
            .and_then(|root| Path::new(root).file_name())
            .and_then(|name| name.to_str())
            .unwrap_or_else(|| self.text(T::ProjectRoot));
        self.file_tree_rows_cache.project(
            tree,
            self.workspace_store.read(cx).tree_epoch(scope),
            expanded.unwrap_or_else(|| empty_string_set()),
            Some((name, collapsed)),
        )
    }

    pub(super) fn file_tree_decoration(
        &self,
        scope: backend_protocol::WorkspaceScope,
        relative_path: &str,
        is_directory: bool,
        cx: &App,
    ) -> Option<DecorationStatus> {
        let path = relative_path.trim_matches('/');
        let backend_protocol::WorkspaceScope::Project(project_id) = scope else {
            // A session worktree is decorated with the run's own changes, the
            // same set its Changed view lists.
            return self.changed_file_trees.status(scope, path, is_directory);
        };
        let decorations = &self
            .workspace_store
            .read(cx)
            .reviews()
            .state(backend_protocol::GitScope::Project(project_id))?
            .snapshot
            .decorated_tree
            .as_ref()?
            .decorations;
        if is_directory {
            decorations.folders.get(path).copied()
        } else {
            decorations.files.get(path).copied()
        }
    }

    pub(super) fn file_tree_list_state(
        &self,
        scope: backend_protocol::WorkspaceScope,
        item_count: usize,
    ) -> ListState {
        let mut states = self.file_tree_list_states.borrow_mut();
        let state = states
            .entry(scope)
            .or_insert_with(|| ListState::new(item_count, ListAlignment::Top, px(28.0)));
        if state.item_count() != item_count {
            state.reset(item_count);
        }
        state.clone()
    }

    pub(super) fn file_tree_project_path<'a>(
        &self,
        scope: backend_protocol::WorkspaceScope,
        cx: &'a App,
    ) -> Option<&'a str> {
        let backend_protocol::WorkspaceScope::Project(project_id) = scope else {
            return None;
        };
        self.sessions
            .read(cx)
            .backend_projects()
            .iter()
            .find(|project| project.id == project_id)
            .map(|project| project.git_repo_path.as_str())
    }

    pub(super) fn persist_file_tree_expansion(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        cx: &App,
    ) {
        let Some(path) = self.file_tree_project_path(scope, cx) else {
            return;
        };
        let Some(key) = file_tree_storage_key(path) else {
            return;
        };
        let mut expanded_paths = self
            .file_tree_expanded
            .get(&scope)
            .map(|paths| paths.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        expanded_paths.sort();
        let value = serde_json::json!({
            "version": 1,
            "expandedPaths": expanded_paths,
            "rootCollapsed": self.file_tree_collapsed_roots.contains(&scope),
            "lastUpdated": self.now_millis(),
        });
        self.draft_ui_state.insert(key.clone(), value.clone());
        self.api.set_ui_value(key, Some(value));
    }

    pub(super) fn attach_workspace_folder(
        &mut self,
        project_id: backend_protocol::ProjectId,
        cx: &mut Context<Self>,
    ) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(self.text(T::AddFolderToProject).into()),
        });
        cx.spawn(async move |shell, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| {
                let path = shell
                    .canonical_path
                    .map_or(path.clone(), |canonical| canonical(&path))
                    .to_string_lossy()
                    .into_owned();
                let scope = backend_protocol::WorkspaceScope::Project(project_id);
                if shell.file_tree_project_path(scope, cx) == Some(path.as_str()) {
                    return;
                }
                let roots = shell
                    .file_tree_attached_roots
                    .entry(project_id)
                    .or_default();
                if roots.iter().any(|root| root.absolute_path == path) {
                    return;
                }
                roots.push(crate::files_state::AttachedWorkspaceRoot {
                    absolute_path: path.clone(),
                    display_name: None,
                });
                shell
                    .file_tree_expanded
                    .entry(scope)
                    .or_default()
                    .insert(path);
                shell.persist_attached_workspace_roots(project_id);
                shell.persist_file_tree_expansion(scope, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn persist_attached_workspace_roots(
        &mut self,
        project_id: backend_protocol::ProjectId,
    ) {
        let roots = self
            .file_tree_attached_roots
            .get(&project_id)
            .cloned()
            .unwrap_or_default();
        let value =
            serde_json::json!({"version": 1, "worktrees": roots, "lastUpdated": self.now_millis()});
        let key = crate::files_state::attached_roots_storage_key(project_id);
        self.draft_ui_state.insert(key.clone(), value.clone());
        self.api.set_ui_value(key, Some(value));
        self.api.sync_attached_workspace_roots(
            backend_protocol::WorkspaceScope::Project(project_id),
            roots,
        );
    }

    pub(super) fn ensure_active_file_tree_path(&mut self, cx: &mut Context<Self>) {
        let resource = self
            .workspace
            .layout
            .active_tab()
            .and_then(|tab| match &tab.kind {
                TabKind::File { path, task_run_id } => self.file_resource(path, *task_run_id),
                _ => None,
            });
        if self.file_tree_active_file == resource {
            return;
        }
        self.file_tree_active_file = resource.clone();
        if let Some(resource) = resource {
            self.expand_file_tree_to_path(resource.scope, &resource.relative_path, cx);
        }
    }

    /// Attached roots remain live after the one-time composer/expansion hydration.
    /// Follows each project's attached roots as the UI-state document holds
    /// them.
    pub(super) fn reconcile_attached_workspace_roots(&mut self, cx: &App) {
        for project in self.sessions.read(cx).backend_projects() {
            let key = crate::files_state::attached_roots_storage_key(project.id);
            let roots = crate::files_state::load_attached_roots(self.draft_ui_state.get(&key));
            self.file_tree_attached_roots.insert(project.id, roots);
        }
    }

    pub(super) fn hydrate_file_tree_expansions(
        &mut self,
        ui_state: &serde_json::Map<String, serde_json::Value>,
        cx: &App,
    ) {
        for project in self.sessions.read(cx).backend_projects() {
            let scope = backend_protocol::WorkspaceScope::Project(project.id);
            let roots = self
                .file_tree_attached_roots
                .entry(project.id)
                .or_insert_with(|| {
                    crate::files_state::load_attached_roots(
                        ui_state.get(&crate::files_state::attached_roots_storage_key(project.id)),
                    )
                })
                .clone();
            self.api.sync_attached_workspace_roots(scope, roots);
            if self.file_tree_expanded.contains_key(&scope) {
                continue;
            }
            if file_tree_storage_key(&project.git_repo_path)
                .and_then(|key| ui_state.get(&key))
                .and_then(|value| value.get("rootCollapsed"))
                .and_then(serde_json::Value::as_bool)
                == Some(true)
            {
                self.file_tree_collapsed_roots.insert(scope);
            }
            let expanded = file_tree_storage_key(&project.git_repo_path)
                .and_then(|key| ui_state.get(&key))
                .filter(|value| value.get("version").and_then(|value| value.as_u64()) == Some(1))
                .and_then(|value| value.get("expandedPaths"))
                .and_then(|value| value.as_array())
                .map(|paths| {
                    paths
                        .iter()
                        .filter_map(|path| path.as_str())
                        .map(str::to_string)
                        .collect::<HashSet<_>>()
                })
                .unwrap_or_default();
            self.file_tree_expanded.insert(scope, expanded);
        }
    }

    pub(super) fn toggle_file_tree_directory(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        path: String,
        cx: &mut Context<Self>,
    ) {
        if path.is_empty() {
            if !self.file_tree_collapsed_roots.remove(&scope) {
                self.file_tree_collapsed_roots.insert(scope);
            }
            if let Some(state) = self.file_tree_list_states.borrow().get(&scope) {
                state.reset(self.file_tree_rows(scope, cx).len());
            }
            self.persist_file_tree_expansion(scope, cx);
            cx.notify();
            return;
        }
        let expanded = self.file_tree_expanded.entry(scope).or_default();
        if !expanded.insert(path.clone()) {
            expanded.remove(&path);
        } else if self
            .workspace_store
            .read(cx)
            .trees()
            .get(&scope)
            .and_then(|state| match state {
                WorkspaceTreeState::Ready(tree) => tree.node(&path),
                _ => None,
            })
            .is_some_and(|node| !node.hydrated && !node.loading)
        {
            self.api.request_workspace_tree(scope, Some(path), false);
        }
        if let Some(state) = self.file_tree_list_states.borrow().get(&scope) {
            state.reset(self.file_tree_rows(scope, cx).len());
        }
        self.persist_file_tree_expansion(scope, cx);
        cx.notify();
    }

    pub(super) fn reveal_file_tree_path(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let path = path.trim_matches('/').to_string();
        if path.is_empty() {
            return;
        }
        self.file_tree_selected = Some((scope, path.clone()));
        self.file_tree_selected_paths
            .insert(scope, vec![path.clone()]);
        self.file_tree_selection_anchor = Some((scope, path.clone()));
        self.expand_file_tree_to_path(scope, &path, cx);
    }

    pub(super) fn expand_file_tree_to_path(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let path = path.trim_end_matches('/').to_string();
        if path.is_empty() {
            return;
        }
        self.file_tree_collapsed_roots.remove(&scope);
        let ancestors = self.file_tree_ancestors(scope, &path);
        self.file_tree_expanded
            .entry(scope)
            .or_default()
            .extend(ancestors);
        self.pending_file_tree_reveal = Some((scope, path));
        self.persist_file_tree_expansion(scope, cx);
        self.advance_pending_file_tree_reveal(cx);
    }

    fn file_tree_ancestors(
        &self,
        scope: backend_protocol::WorkspaceScope,
        path: &str,
    ) -> Vec<String> {
        if let backend_protocol::WorkspaceScope::Project(id) = scope {
            if let Some(root) = self
                .file_tree_attached_roots
                .get(&id)
                .into_iter()
                .flatten()
                .find(|root| Path::new(path).strip_prefix(&root.absolute_path).is_ok())
            {
                let relative = Path::new(path)
                    .strip_prefix(&root.absolute_path)
                    .unwrap()
                    .to_string_lossy();
                return std::iter::once(root.absolute_path.clone())
                    .chain(
                        ancestor_relative_paths(&relative)
                            .into_iter()
                            .map(|ancestor| {
                                format!("{}/{}", root.absolute_path.trim_end_matches('/'), ancestor)
                            }),
                    )
                    .collect();
            }
        }
        ancestor_relative_paths(path)
    }

    pub(super) fn advance_pending_file_tree_reveal(&mut self, cx: &mut Context<Self>) {
        let Some((scope, path)) = self.pending_file_tree_reveal.clone() else {
            return;
        };
        let Some(WorkspaceTreeState::Ready(tree)) =
            self.workspace_store.read(cx).trees().get(&scope)
        else {
            self.api.request_workspace_tree(scope, None, false);
            return;
        };
        for ancestor in self.file_tree_ancestors(scope, &path) {
            match tree.node(&ancestor) {
                Some(node) if node.hydrated => {}
                Some(node) if node.loading => return,
                Some(_) => {
                    self.api
                        .request_workspace_tree(scope, Some(ancestor), false);
                    return;
                }
                None => return,
            }
        }
        let rows = self.file_tree_rows(scope, cx);
        let Some(index) = rows.iter().position(|row| row.relative_path == path) else {
            return;
        };
        let state = self.file_tree_list_state(scope, rows.len());
        if !super::render::center_list_row(&state, index, 28.0) {
            if self.workspace.chrome.right_dock.active_panel == Some(RightDockPanel::FileTree)
                && !self.workspace.chrome.right_dock.collapsed
                && self.active_workspace_scope(cx) == Some(scope)
            {
                cx.notify();
            }
            return;
        }
        self.pending_file_tree_reveal = None;
        cx.notify();
    }

    pub(super) fn select_file_tree_row(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        rows: &[VisibleFileRow],
        index: usize,
        extend: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = rows.get(index) else {
            return;
        };
        let path = row.relative_path.clone();
        self.file_tree_keyboard_focus = Some((scope, path.clone()));
        if extend {
            self.file_tree_selected = Some((scope, path.clone()));
            let visible_paths = rows
                .iter()
                .map(|row| row.relative_path.clone())
                .collect::<Vec<_>>();
            let anchor = self
                .file_tree_selection_anchor
                .as_ref()
                .filter(|(anchor_scope, _)| *anchor_scope == scope)
                .map(|(_, anchor)| anchor.clone());
            let selected = visible_file_range_paths(&visible_paths, anchor.as_deref(), &path);
            self.file_tree_selected_paths.insert(scope, selected);
            if self
                .file_tree_selection_anchor
                .as_ref()
                .is_none_or(|(anchor_scope, _)| *anchor_scope != scope)
            {
                self.file_tree_selection_anchor = Some((scope, path.clone()));
            }
        } else {
            self.file_tree_selection_anchor = Some((scope, path));
        }
        if let Some(state) = self.file_tree_list_states.borrow().get(&scope) {
            state.scroll_to_reveal_item(index);
        }
        cx.notify();
    }

    pub(super) fn select_file_tree_pointer(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        target_path: String,
        shift: bool,
        alt: bool,
        preserve: bool,
        cx: &mut Context<Self>,
    ) {
        self.file_tree_keyboard_focus = Some((scope, target_path.clone()));
        self.file_tree_selected = Some((scope, target_path.clone()));
        if preserve {
            cx.notify();
            return;
        }
        if shift {
            let visible_paths = self
                .file_tree_rows(scope, cx)
                .iter()
                .map(|row| row.relative_path.clone())
                .collect::<Vec<_>>();
            let anchor = self
                .file_tree_selection_anchor
                .as_ref()
                .filter(|(anchor_scope, _)| *anchor_scope == scope)
                .map(|(_, anchor)| anchor.clone());
            self.file_tree_selected_paths.insert(
                scope,
                visible_file_range_paths(&visible_paths, anchor.as_deref(), &target_path),
            );
            if anchor.is_none() {
                self.file_tree_selection_anchor = Some((scope, target_path));
            }
        } else if alt {
            let selected = self.file_tree_selected_paths.entry(scope).or_default();
            if let Some(index) = selected.iter().position(|path| path == &target_path) {
                selected.remove(index);
            } else {
                selected.push(target_path.clone());
            }
            self.file_tree_selection_anchor = Some((scope, target_path));
        } else {
            self.file_tree_selected_paths
                .insert(scope, vec![target_path.clone()]);
            self.file_tree_selection_anchor = Some((scope, target_path));
        }
        cx.notify();
    }

    pub(super) fn select_file_tree_context_target(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        target_path: String,
    ) -> Vec<String> {
        let current = self
            .file_tree_selected_paths
            .get(&scope)
            .cloned()
            .unwrap_or_default();
        let target_was_selected = current.iter().any(|path| path == &target_path);
        let selected = context_file_selection_paths(&current, &target_path);
        self.file_tree_selected = Some((scope, target_path.clone()));
        self.file_tree_selected_paths
            .insert(scope, selected.clone());
        if !target_was_selected {
            self.file_tree_selection_anchor = Some((scope, target_path));
        }
        normalize_file_operation_paths(&selected)
    }

    pub(super) fn handle_file_tree_key(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.file_tree_focus.is_focused(window) {
            return false;
        }
        let Some(scope) = self.active_workspace_scope(cx) else {
            return false;
        };
        let rows = self.file_tree_rows(scope, cx);
        if rows.is_empty() {
            return false;
        }
        let selected_index = self
            .file_tree_keyboard_focus
            .as_ref()
            .or(self.file_tree_selected.as_ref())
            .filter(|(selected_scope, _)| *selected_scope == scope)
            .and_then(|(_, selected_path)| {
                rows.iter()
                    .position(|row| &row.relative_path == selected_path)
            });
        let index = selected_index.unwrap_or(0);
        match key {
            "up" | "arrowup" | "down" | "arrowdown" | "home" | "end" => {
                if let Some(next) =
                    crate::files_state::file_tree_navigation_index(selected_index, rows.len(), key)
                {
                    self.select_file_tree_row(scope, &rows, next, modifiers.shift, cx);
                    if modifiers.secondary(cx)
                        && matches!(key, "up" | "arrowup" | "down" | "arrowdown")
                        && !rows[next].is_directory
                    {
                        self.open_workspace_file(scope, rows[next].relative_path.clone(), cx);
                    }
                }
                true
            }
            "right" | "arrowright" if rows[index].is_directory => {
                if rows[index].is_expanded {
                    if rows
                        .get(index + 1)
                        .is_some_and(|child| child.depth > rows[index].depth)
                    {
                        self.select_file_tree_row(scope, &rows, index + 1, false, cx);
                    }
                } else {
                    self.toggle_file_tree_directory(scope, rows[index].relative_path.clone(), cx);
                }
                true
            }
            "left" | "arrowleft" => {
                if rows[index].is_directory && rows[index].is_expanded {
                    self.toggle_file_tree_directory(scope, rows[index].relative_path.clone(), cx);
                } else if rows[index].depth > 0 {
                    if let Some(parent_index) = (0..index)
                        .rev()
                        .find(|candidate| rows[*candidate].depth + 1 == rows[index].depth)
                    {
                        self.select_file_tree_row(scope, &rows, parent_index, false, cx);
                    }
                }
                true
            }
            "enter" | "return" | "space" | " " => {
                if rows[index].is_directory {
                    self.toggle_file_tree_directory(scope, rows[index].relative_path.clone(), cx);
                } else {
                    self.open_workspace_file(scope, rows[index].relative_path.clone(), cx);
                }
                true
            }
            _ if !modifiers.secondary(cx)
                && !modifiers.control
                && !modifiers.alt
                && key.chars().count() == 1
                && key.chars().all(|character| !character.is_control()) =>
            {
                let now = ShellHost::now(cx);
                if self.file_tree_typeahead_at.is_none_or(|previous| {
                    now.saturating_duration_since(previous) > Duration::from_millis(700)
                }) {
                    self.file_tree_typeahead.clear();
                }
                self.file_tree_typeahead.push_str(key);
                self.file_tree_typeahead_at = Some(now);
                let needle = self.file_tree_typeahead.to_lowercase();
                let candidate = (index + 1..rows.len()).chain(0..=index).find(|candidate| {
                    rows[*candidate]
                        .display_name
                        .to_lowercase()
                        .starts_with(&needle)
                });
                if let Some(candidate) = candidate {
                    self.select_file_tree_row(scope, &rows, candidate, false, cx);
                }
                true
            }
            _ => false,
        }
    }

    pub(super) fn open_workspace_file(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        path: String,
        cx: &mut Context<Self>,
    ) {
        if let backend_protocol::WorkspaceScope::Project(project_id) = scope {
            if self.active_server_project_id() != Some(project_id) {
                if let Some(project) = self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id == project_id)
                    .cloned()
                {
                    self.switch_to_project(project.id, project.git_repo_path, cx);
                }
            }
        }
        self.expand_file_tree_to_path(scope, &path, cx);
        if !is_direct_binary_view_path(&path) {
            let run = match scope {
                backend_protocol::WorkspaceScope::Run(id) => Some(id),
                _ => None,
            };
            if let Some(resource) = self.file_resource(&path, run) {
                self.api.request_file_document(resource, false);
            }
        }
        self.workspace.layout.open_tab(
            TabKind::File {
                path,
                task_run_id: match scope {
                    backend_protocol::WorkspaceScope::Project(_) => None,
                    backend_protocol::WorkspaceScope::Run(run_id) => Some(run_id),
                },
            },
            OpenTabOptions::default(),
        );
        self.ensure_open_file_images(cx);
        self.persist_workspace_ui();
        cx.notify();
    }
}

#[cfg(test)]
mod document_tests {
    use std::rc::Rc;

    use super::*;
    use crate::shell::host::ManualClock;
    use crate::shell::test_host::{open_fixture_project, open_window_writing_files};

    /// Lets the window's feed and drivers run: both wait on timers, so time
    /// moves on a little (well short of the closing window's write timeout).
    fn settle(clock: &ManualClock, cx: &mut gpui::VisualTestContext) {
        for _ in 0..4 {
            let tick = Duration::from_millis(20);
            clock.advance(tick);
            cx.executor().advance_clock(tick);
            cx.run_until_parked();
        }
    }

    /// Opens `path` of the fixture project in a tab and lands its read.
    fn open_document(
        shell: &Entity<ChroShell>,
        clock: &ManualClock,
        cx: &mut gpui::VisualTestContext,
        path: &str,
    ) -> (TabId, FileResourceKey) {
        let project = open_fixture_project(shell, cx);
        let scope = backend_protocol::WorkspaceScope::Project(project);
        let resource = FileResourceKey::new(scope, path).unwrap();
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.open_workspace_file(scope, path.into(), cx);
                let request = shell
                    .api
                    .drain_file_document_loads()
                    .into_iter()
                    .find(|request| request.resource == resource)
                    .expect("the tab reads its document");
                shell.api.publish_file_document(
                    request,
                    Ok(backend_protocol::ProjectFile {
                        relative_path: path.into(),
                        content: "draft".into(),
                        size: 5,
                        truncated: false,
                        modified_at: None,
                        revision: Some("disk-0".into()),
                    }),
                );
            })
        });
        settle(clock, cx);
        let tab_id = cx.update(|_, cx| {
            shell
                .read(cx)
                .workspace
                .layout
                .active_tab()
                .map(|tab| tab.id)
                .expect("the file tab is active")
        });
        (tab_id, resource)
    }

    #[gpui::test]
    fn closing_the_last_tab_of_a_saved_document_releases_it(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, _host) = open_window_writing_files(clock.clone(), cx);
        let cx = &mut window_cx;
        let (tab_id, resource) = open_document(&shell, &clock, cx, "notes.txt");
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(shell.file_editor_sessions.contains_key(&resource));
            assert!(shell
                .api
                .open_document_subscriptions()
                .contains(&resource.scope));
        });

        cx.update(|_, cx| shell.update(cx, |shell, cx| shell.close_tab(tab_id, cx)));
        settle(&clock, cx);

        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(!shell.file_editor_sessions.contains_key(&resource));
            assert!(!shell.file_codemirror_sessions.contains_key(&resource));
            assert!(!shell.documents.read(cx).contains(&resource));
            assert!(!shell.api.holds_file_document(&resource));
            assert!(shell.api.open_document_subscriptions().is_empty());
        });
    }

    #[gpui::test]
    fn a_document_closed_while_it_saves_goes_once_its_write_lands(cx: &mut gpui::TestAppContext) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = open_window_writing_files(clock.clone(), cx);
        let cx = &mut window_cx;
        let (tab_id, resource) = open_document(&shell, &clock, cx, "notes.txt");

        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.file_editor_changed(resource.clone(), "edited".into(), cx);
                shell.close_tab(tab_id, cx);
            })
        });
        settle(&clock, cx);
        assert_eq!(host.held_file_writes(), ["edited"]);
        cx.update(|_, cx| {
            assert!(
                shell.read(cx).file_editor_sessions.contains_key(&resource),
                "the editor stays while its write is out"
            );
        });

        host.land_file_write();
        settle(&clock, cx);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(!shell.file_editor_sessions.contains_key(&resource));
            assert!(!shell.api.holds_file_document(&resource));
        });
    }

    /// An edit made while the previous save is out, then the window closing:
    /// the closed window applies no result, yet the newest text is written
    /// right after the first write lands.
    #[gpui::test]
    fn closing_the_window_writes_an_edit_made_during_the_previous_save(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx, host) = open_window_writing_files(clock.clone(), cx);
        let cx = &mut window_cx;
        let (_, resource) = open_document(&shell, &clock, cx, "notes.txt");
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                shell.file_editor_changed(resource.clone(), "A".into(), cx);
                shell.save_file_editor_now(resource.clone(), cx);
            })
        });
        settle(&clock, cx);
        assert_eq!(host.held_file_writes(), ["A"]);

        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.file_editor_changed(resource.clone(), "AB".into(), cx);
                shell.prepare_window_close(window, cx);
            })
        });
        settle(&clock, cx);
        host.land_file_write();
        settle(&clock, cx);
        assert_eq!(host.held_file_writes(), ["AB"]);
        host.land_file_write();
        settle(&clock, cx);
        cx.update(|_, cx| {
            let document = shell.read(cx).file_editor_sessions[&resource].doc();
            assert!(!document.has_unsaved_work());
            assert_eq!(document.disk_revision.as_deref(), Some("disk-2"));
        });
    }
}
