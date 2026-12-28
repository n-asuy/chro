//! Composer attachments, gallery assets, and shell service pumps.

mod destination;
mod session_matches;
mod support;

pub(super) use destination::*;
pub(super) use session_matches::{PopoverSession, SessionMatcher};
pub(super) use support::*;

use super::*;

// The feed snapshot still contains several workspace-wide projections. Drain
// roughly once per high-refresh frame so token bursts do not turn immediate wakeups
// into unbounded full-snapshot cloning.
const UI_FEED_COALESCE_WINDOW: std::time::Duration = std::time::Duration::from_millis(8);

impl ChroShell {
    pub(super) fn composer_destination_available(&self, tab_id: TabId, cx: &App) -> bool {
        let (project_id, path) = self.composer_project_context(tab_id, cx);
        composer_has_destination(
            project_id.is_some(),
            path.is_some_and(|path| !path.trim().is_empty()),
            self.task_id_for_tab(tab_id).is_some(),
        )
    }

    pub(super) fn gallery_scope(
        &self,
        task_run_id: Option<backend_protocol::RunId>,
    ) -> Option<backend_protocol::WorkspaceScope> {
        task_run_id.map_or_else(
            || {
                self.workspace
                    .active_project()
                    .and_then(|project| project.server_project_id)
                    .map(backend_protocol::WorkspaceScope::Project)
            },
            |run_id| Some(backend_protocol::WorkspaceScope::Run(run_id)),
        )
    }

    pub(super) fn ensure_gallery_loaded(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        force: bool,
    ) {
        if !force && self.galleries.contains_key(&scope) {
            return;
        }
        let generation = self
            .galleries
            .get(&scope)
            .map_or(1, |state| state.generation.wrapping_add(1));
        self.galleries.insert(
            scope,
            GalleryPaneState {
                generation,
                load: GalleryLoadState::Loading,
            },
        );
        self.api.request_gallery(scope, generation);
    }

    pub(super) fn ensure_open_galleries(&mut self) {
        let scopes = self
            .workspace
            .layout
            .tabs()
            .into_iter()
            .filter_map(|tab| match &tab.kind {
                TabKind::Gallery { task_run_id } => self.gallery_scope(*task_run_id),
                _ => None,
            })
            .collect::<HashSet<_>>();
        for scope in scopes {
            self.ensure_gallery_loaded(scope, false);
        }
        self.api.sync_gallery_subscriptions(
            self.galleries
                .iter()
                .filter(|(scope, _)| {
                    self.workspace.layout.tabs().iter().any(|tab| {
                        matches!(
                            &tab.kind,
                            TabKind::Gallery { task_run_id }
                                if self.gallery_scope(*task_run_id) == Some(**scope)
                        )
                    })
                })
                .map(|(scope, state)| (*scope, state.generation))
                .collect(),
        );
    }

    pub(super) fn apply_gallery_result(&mut self, result: GalleryResult) {
        let Some(state) = self.galleries.get(&result.scope) else {
            return;
        };
        if state.generation != result.generation {
            return;
        }
        let load = match result.result {
            Ok(envelope) => {
                let video_paths = envelope
                    .items
                    .iter()
                    .filter(|item| item.kind == "video")
                    .map(|item| item.relative_path.clone())
                    .collect::<HashSet<_>>();
                self.gallery_video_thumbnails.retain(|(scope, path), _| {
                    *scope != result.scope || video_paths.contains(path)
                });
                for relative_path in video_paths {
                    self.gallery_video_thumbnails.insert(
                        (result.scope, relative_path.clone()),
                        GalleryVideoThumbnailState::Loading,
                    );
                    self.api
                        .request_gallery_video_thumbnail(result.scope, relative_path);
                }
                GalleryLoadState::Ready(envelope)
            }
            Err(error) => GalleryLoadState::Failed(error),
        };
        if let Some(state) = self.galleries.get_mut(&result.scope) {
            state.load = load;
        }
    }

    pub(super) fn apply_gallery_video_thumbnail_result(
        &mut self,
        result: GalleryVideoThumbnailResult,
    ) {
        let key = (result.scope, result.relative_path);
        if !self.gallery_video_thumbnails.contains_key(&key) {
            return;
        }
        let state = match result.result {
            Ok(bytes) => GalleryVideoThumbnailState::Ready(Arc::new(GpuiImage::from_bytes(
                ImageFormat::Png,
                bytes,
            ))),
            Err(_) => GalleryVideoThumbnailState::Failed,
        };
        self.gallery_video_thumbnails.insert(key, state);
    }

    pub(super) fn refresh_gallery(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        cx: &mut Context<Self>,
    ) {
        self.ensure_gallery_loaded(scope, true);
        cx.notify();
    }

    pub(super) fn gallery_list_state(
        &self,
        scope: backend_protocol::WorkspaceScope,
        row_count: usize,
        row_height: f32,
    ) -> ListState {
        let mut states = self.gallery_list_states.borrow_mut();
        let state = states
            .entry(scope)
            .or_insert_with(|| ListState::new(row_count, ListAlignment::Top, px(row_height * 2.0)));
        if state.item_count() != row_count {
            state.reset(row_count);
        }
        state.clone()
    }

    pub(super) fn gallery_focus_handle(
        &self,
        scope: backend_protocol::WorkspaceScope,
        key: &str,
        cx: &mut Context<Self>,
    ) -> FocusHandle {
        self.gallery_tile_focus_handles
            .borrow_mut()
            .entry((scope, key.to_string()))
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(super) fn record_gallery_grid_width(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        width: f32,
        cx: &mut Context<Self>,
    ) {
        let next = gallery_grid_layout(width);
        let unchanged = self
            .gallery_grid_layouts
            .get(&scope)
            .is_some_and(|current| {
                current.columns == next.columns && (current.tile_size - next.tile_size).abs() < 0.5
            });
        if unchanged {
            return;
        }
        self.gallery_grid_layouts.insert(scope, next);
        // ListState caches measured row heights. Recreate it when the responsive
        // tile geometry changes while leaving the state untouched on ordinary
        // paints so scrolling never jumps back to the first row.
        self.gallery_list_states.borrow_mut().remove(&scope);
        cx.notify();
    }

    pub(super) fn open_gallery_item(
        &mut self,
        scope: backend_protocol::WorkspaceScope,
        relative_path: String,
        cx: &mut Context<Self>,
    ) {
        let task_run_id = match scope {
            backend_protocol::WorkspaceScope::Project(_) => None,
            backend_protocol::WorkspaceScope::Run(run_id) => Some(run_id),
        };
        self.open_conversation_file_path(relative_path, task_run_id, cx);
    }

    pub(super) fn attach_file_to_composer(
        &mut self,
        tab_id: TabId,
        path: String,
        is_file: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor) = self
            .composers
            .get(&tab_id)
            .map(|composer| {
                let composer = composer.read(cx);
                (
                    composer.content().to_string(),
                    composer.selected_byte_range().end,
                )
            })
            .unwrap_or_default();
        let (replacement_text, replacement_cursor, atom_anchor) =
            insert_composer_atom_space(&text, cursor);
        let mut draft = self
            .stored_draft(tab_id)
            .unwrap_or_else(|| StoredPromptDraft::plain_text("", self.now_millis()));
        draft.set_text_content(&replacement_text, self.now_millis());
        draft.add_file_at(atom_anchor, path, is_file, None, self.now_millis());
        let atoms = Self::composer_inline_atoms(&draft);
        self.save_composer_draft(tab_id, draft);
        if let Some(composer) = self.composers.get(&tab_id) {
            let focus = composer.read(cx).focus_handle();
            composer.update(cx, |input, cx| {
                input.set_content_with_cursor_as_edit(replacement_text, replacement_cursor, cx);
                input.set_inline_atoms(atoms, cx);
            });
            focus.focus(window, cx);
        }
        self.dismiss_sidebar_preview();
        cx.notify();
    }

    pub(super) fn attach_annotations_to_composer(
        &mut self,
        tab_id: TabId,
        page: domain_rules::prompt_markup::PageAnnotations,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, _cursor) = self
            .composers
            .get(&tab_id)
            .map(|composer| {
                let composer = composer.read(cx);
                (
                    composer.content().to_string(),
                    composer.selected_byte_range().end,
                )
            })
            .unwrap_or_default();
        let (replacement_text, replacement_cursor, atom_anchor) =
            append_composer_annotation_space(&text);
        let mut draft = self
            .stored_draft(tab_id)
            .unwrap_or_else(|| StoredPromptDraft::plain_text("", self.now_millis()));
        draft.set_text_content(&replacement_text, self.now_millis());
        draft.add_annotations_at(atom_anchor, page, self.now_millis());
        let atoms = Self::composer_inline_atoms(&draft);
        self.save_composer_draft(tab_id, draft);
        if let Some(composer) = self.composers.get(&tab_id) {
            let focus = composer.read(cx).focus_handle();
            composer.update(cx, |input, cx| {
                input.set_content_with_cursor_as_edit(replacement_text, replacement_cursor, cx);
                input.set_inline_atoms(atoms, cx);
            });
            focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn attach_session_to_composer(
        &mut self,
        tab_id: TabId,
        task_id: TaskId,
        branch: Option<String>,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (text, cursor) = self
            .composers
            .get(&tab_id)
            .map(|composer| {
                let composer = composer.read(cx);
                (
                    composer.content().to_string(),
                    composer.selected_byte_range().end,
                )
            })
            .unwrap_or_default();
        let (replacement_text, replacement_cursor, atom_anchor) =
            insert_composer_atom_space(&text, cursor);
        let mut draft = self
            .stored_draft(tab_id)
            .unwrap_or_else(|| StoredPromptDraft::plain_text("", self.now_millis()));
        draft.set_text_content(&replacement_text, self.now_millis());
        draft.add_session_at(
            atom_anchor,
            task_id.to_string(),
            branch,
            title,
            self.now_millis(),
        );
        let atoms = Self::composer_inline_atoms(&draft);
        self.save_composer_draft(tab_id, draft);
        if let Some(composer) = self.composers.get(&tab_id) {
            let focus = composer.read(cx).focus_handle();
            composer.update(cx, |input, cx| {
                input.set_content_with_cursor_as_edit(replacement_text, replacement_cursor, cx);
                input.set_inline_atoms(atoms, cx);
            });
            focus.focus(window, cx);
        }
        self.dismiss_sidebar_preview();
        cx.notify();
    }

    pub(super) fn initialize_composer_repository(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        let Some(state) = self.execution_options.get_mut(&tab_id) else {
            return;
        };
        if state.loading || state.is_repository {
            return;
        }
        state.loading = true;
        state.error = None;
        state.generation = state.generation.wrapping_add(1);
        self.api.request_project_branches(ProjectBranchesRequest {
            tab_id: tab_id.as_uuid(),
            generation: state.generation,
            project_id: state.project_id,
            workspace_path: state.project_path.clone(),
            initialize_git: true,
        });
        cx.notify();
    }

    pub(super) fn choose_composer_images(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        self.composer_tools_menu = None;
        if self.tab_on_remote_host(tab_id, cx) {
            return;
        }
        let picked = self.host.pick(ui_core::host::PickRequest {
            title: self.text(T::AddPhotosLabel).into(),
            kind: ui_core::host::PickKind::Files {
                multiple: true,
                mime_types: vec!["image/*".into()],
            },
        });
        cx.spawn(async move |shell, cx| {
            let Ok(Some(files)) = picked.await else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| shell.queue_image_files(tab_id, files, cx));
        })
        .detach();
        cx.notify();
    }

    /// Attaches the images among paths dropped or pasted from outside the
    /// app; the host grants the paths first.
    pub(super) fn queue_image_paths(
        &mut self,
        tab_id: TabId,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let granted = self.host.grant_paths(
            paths
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        );
        cx.spawn(async move |shell, cx| {
            let Ok(entries) = granted.await else {
                return;
            };
            let files = entries
                .into_iter()
                .filter(|entry| !entry.directory)
                .map(|entry| entry.file)
                .collect();
            let _ = shell.update(cx, |shell, cx| shell.queue_image_files(tab_id, files, cx));
        })
        .detach();
    }

    /// Reads the images among `files` through the host and queues their
    /// upload; the grants end once read.
    fn queue_image_files(
        &mut self,
        tab_id: TabId,
        files: Vec<ui_core::host::PickedFile>,
        cx: &mut Context<Self>,
    ) {
        if !self.composer_destination_available(tab_id, cx) {
            self.session_ui
                .prompt_errors
                .insert(tab_id, self.text(T::WorkspaceNotSetError).to_string());
            cx.notify();
            return;
        }
        let reads = files
            .into_iter()
            .map(|file| {
                let mime_type = image_mime_type(std::path::Path::new(&file.name));
                let read = mime_type.map(|_| {
                    self.host
                        .file(ui_core::host::FileOperation::Read { token: file.token })
                });
                let release = self
                    .host
                    .file(ui_core::host::FileOperation::Release { token: file.token });
                async move {
                    let result = match read {
                        Some(read) => Some(match read.await {
                            Ok(ui_core::host::FileResult::Bytes(bytes)) => Ok(bytes),
                            Ok(_) => Err("not a file".to_owned()),
                            Err(error) => Err(error.to_string()),
                        }),
                        None => None,
                    };
                    let _ = release.await;
                    result.map(|result| (file.name, mime_type.unwrap_or_default(), result))
                }
            })
            .collect::<Vec<_>>();
        cx.spawn(async move |shell, cx| {
            let loaded = futures::future::join_all(reads).await;
            let _ = shell.update(cx, |shell, cx| {
                for (name, mime_type, bytes) in loaded.into_iter().flatten() {
                    let bytes = match bytes {
                        Ok(bytes) => bytes,
                        Err(error) => {
                            let message = shell
                                .text(T::ImageUploadFailed)
                                .replace("{name}", &name)
                                .replace("{error}", &error);
                            shell.session_ui.prompt_errors.insert(tab_id, message);
                            continue;
                        }
                    };
                    let preview =
                        GpuiImage::from_bytes(image_format_for_mime(mime_type), bytes.clone());
                    shell.enqueue_image_upload(
                        tab_id,
                        name,
                        mime_type.to_owned(),
                        bytes,
                        ImageUploadPreview(Arc::new(preview)),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn global_file_drop_target(&self, window: &Window, cx: &App) -> Option<TabId> {
        self.composers
            .iter()
            .find_map(|(tab_id, composer)| {
                composer
                    .read(cx)
                    .focus_handle()
                    .is_focused(window)
                    .then_some(*tab_id)
            })
            .or_else(|| {
                self.active_surface_tab()
                    .filter(|tab| matches!(tab.kind, TabKind::Overview | TabKind::Session { .. }))
                    .map(|tab| tab.id)
            })
    }

    /// Attaches the images among files pasted into a composer; `false`
    /// when there were none, so the clipboard's text is pasted instead.
    pub(super) fn attach_pasted_files(
        &mut self,
        tab_id: TabId,
        files: Vec<ui_core::host::Blob>,
        cx: &mut Context<Self>,
    ) -> bool {
        let mut attached = false;
        for file in files {
            let Some(mime_type) = image_mime_type(std::path::Path::new(&file.name)) else {
                continue;
            };
            let preview =
                GpuiImage::from_bytes(image_format_for_mime(mime_type), file.bytes.clone());
            self.enqueue_image_upload(
                tab_id,
                file.name,
                mime_type.to_owned(),
                file.bytes,
                ImageUploadPreview(Arc::new(preview)),
                cx,
            );
            attached = true;
        }
        if attached {
            cx.notify();
        }
        attached
    }

    pub(super) fn enqueue_image_upload(
        &mut self,
        tab_id: TabId,
        name: String,
        mime_type: String,
        bytes: Vec<u8>,
        preview: ImageUploadPreview,
        cx: &App,
    ) {
        // A remote host refuses image attachments: dropped or pasted images
        // are not queued for a session there.
        if self.tab_on_remote_host(tab_id, cx) {
            return;
        }
        let client_id = uuid::Uuid::new_v4();
        let upload = ImageUploadMultipart {
            file_name: name.clone(),
            mime_type: Some(mime_type),
            bytes,
        };
        let waiting = self.task_runs_loading_for_tab(tab_id, cx);
        self.image_uploads
            .entry(tab_id)
            .or_default()
            .push(ImageUploadItem {
                client_id,
                name,
                preview,
                upload: upload.clone(),
                status: if waiting {
                    ImageUploadStatus::WaitingForRuns
                } else {
                    ImageUploadStatus::Uploading
                },
            });
        if waiting {
            return;
        }
        self.api.request_image_upload(PendingImageUpload {
            tab_id: tab_id.as_uuid(),
            client_id,
            target: self.image_upload_target(tab_id, cx),
            upload,
        });
    }

    pub(super) fn task_runs_loading_for_tab(&self, tab_id: TabId, cx: &App) -> bool {
        self.task_id_for_tab(tab_id).is_some_and(|task_id| {
            self.sessions
                .read(cx)
                .task_runs()
                .get(&task_id)
                .is_none_or(|state| state.loading)
        })
    }

    pub(super) fn resume_image_uploads(&mut self, cx: &App) {
        let ready = self
            .image_uploads
            .keys()
            .copied()
            .filter(|tab| !self.task_runs_loading_for_tab(*tab, cx))
            .collect::<Vec<_>>();
        for tab_id in ready {
            let target = self.image_upload_target(tab_id, cx);
            if let Some(items) = self.image_uploads.get_mut(&tab_id) {
                for item in items
                    .iter_mut()
                    .filter(|item| matches!(item.status, ImageUploadStatus::WaitingForRuns))
                {
                    item.status = ImageUploadStatus::Uploading;
                    self.api.request_image_upload(PendingImageUpload {
                        tab_id: tab_id.as_uuid(),
                        client_id: item.client_id,
                        target,
                        upload: item.upload.clone(),
                    });
                }
            }
        }
    }

    pub(super) fn image_upload_target(&self, tab_id: TabId, cx: &App) -> ImageUploadTarget {
        self.selected_run_id_for_tab(tab_id, cx)
            .map(ImageUploadTarget::Run)
            .unwrap_or(ImageUploadTarget::Global)
    }

    pub(super) fn apply_image_upload_result(&mut self, result: crate::services::ImageUploadResult) {
        let locale = self.locale();
        let tab_id = TabId(result.tab_id);
        let Some(item) = self.image_uploads.get_mut(&tab_id).and_then(|items| {
            items
                .iter_mut()
                .find(|item| item.client_id == result.client_id)
        }) else {
            return;
        };
        item.status = match result.result {
            Ok(image) => ImageUploadStatus::Uploaded(image),
            Err(error) => {
                let message = locale
                    .original_text(T::ImageUploadFailed)
                    .replace("{name}", &item.name)
                    .replace("{error}", &error);
                self.session_ui
                    .prompt_errors
                    .insert(tab_id, message.clone());
                ImageUploadStatus::Error(message)
            }
        };
    }

    pub(super) fn retry_image_upload(
        &mut self,
        tab_id: TabId,
        client_id: uuid::Uuid,
        cx: &mut Context<Self>,
    ) {
        let waiting = self.task_runs_loading_for_tab(tab_id, cx);
        let target = self.image_upload_target(tab_id, cx);
        let Some(item) = self
            .image_uploads
            .get_mut(&tab_id)
            .and_then(|items| items.iter_mut().find(|item| item.client_id == client_id))
        else {
            return;
        };
        item.status = if waiting {
            ImageUploadStatus::WaitingForRuns
        } else {
            ImageUploadStatus::Uploading
        };
        if waiting {
            cx.notify();
            return;
        }
        self.api.request_image_upload(PendingImageUpload {
            tab_id: tab_id.as_uuid(),
            client_id,
            target,
            upload: item.upload.clone(),
        });
        cx.notify();
    }

    pub(super) fn remove_image_upload(
        &mut self,
        tab_id: TabId,
        client_id: uuid::Uuid,
        cx: &mut Context<Self>,
    ) {
        let Some(items) = self.image_uploads.get_mut(&tab_id) else {
            return;
        };
        let Some(index) = items.iter().position(|item| item.client_id == client_id) else {
            return;
        };
        let removed = items.remove(index);
        if let ImageUploadStatus::Uploaded(image) = removed.status {
            self.api.request_image_delete(image.id);
        }
        if items.is_empty() {
            self.image_uploads.remove(&tab_id);
        }
        cx.notify();
    }

    pub(super) fn ensure_composer_setting_search(&mut self, tab_id: TabId, cx: &mut Context<Self>) {
        if self.composer_setting_search_inputs.contains_key(&tab_id) {
            return;
        }
        let input = PromptInput::build(cx, self.text(T::ComposerSearchPlaceholder));
        let target = cx.weak_entity();
        let submit_target = target.clone();
        input.update(cx, |input, _cx| {
            input.set_single_line(true);
            input.set_submit_on_plain_enter(true);
            input.set_on_change(move |query, _, cx| {
                let _ = target.update(cx, |shell, cx| {
                    if let Some(state) = shell.composer_popovers.get_mut(&tab_id) {
                        state.setting_filter = query.to_string();
                        state.active_index = 0;
                        cx.notify();
                    }
                });
            });
            input.set_on_popup_key(move |key, _, window, cx| {
                submit_target
                    .update(cx, |shell, cx| {
                        shell.handle_composer_popover_key(tab_id, key, None, window, cx)
                    })
                    .unwrap_or(false)
            });
        });
        self.composer_setting_search_inputs.insert(tab_id, input);
    }

    pub(in crate::shell) fn focus_composer_setting_search(
        &self,
        tab_id: TabId,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        cx.defer_in(window, move |shell, window, cx| {
            if shell.composer_popovers.get(&tab_id).is_some_and(|state| {
                matches!(
                    state.view,
                    ComposerPopoverView::Runtime
                        | ComposerPopoverView::Model
                        | ComposerPopoverView::Reasoning
                )
            }) {
                if let Some(input) = shell.composer_setting_search_inputs.get(&tab_id) {
                    input.read(cx).focus_handle().focus(window, cx);
                }
            } else if let Some(input) = shell.composers.get(&tab_id) {
                input.read(cx).focus_handle().focus(window, cx);
            }
        });
    }

    pub(super) fn composer_setting_items(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Vec<ComposerPopoverItem> {
        let Some(profile) = self.profile_for_tab(tab_id, cx) else {
            return Vec::new();
        };
        let models = self.agents.read(cx).runtime_models();
        let locks = self.executor_locks(tab_id, cx);
        let mut items = Vec::new();
        if !locks.runtime_locked {
            items.push(ComposerPopoverItem::SettingCategory {
                view: ComposerPopoverView::Runtime,
                label: "Runtime",
                value: runtime_options::runtime_label(profile.executor).into(),
                icon: "settings",
            });
        }
        if !locks.model_locked {
            items.push(ComposerPopoverItem::SettingCategory {
                view: ComposerPopoverView::Model,
                label: self.text(T::ModelAxisLabel),
                value: runtime_options::model_label(profile, &models),
                icon: "sparkles",
            });
        }
        if !locks.model_locked && !runtime_options::reasoning_options(profile, &models).is_empty() {
            items.push(ComposerPopoverItem::SettingCategory {
                view: ComposerPopoverView::Reasoning,
                label: self.text(T::ReasoningLabel),
                value: runtime_options::profile_reasoning_label(profile, &models),
                icon: "asterisk",
            });
        }
        items
    }

    pub(super) fn composer_popover_items(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Vec<ComposerPopoverItem> {
        let Some(state) = self.composer_popovers.get(&tab_id) else {
            return Vec::new();
        };
        if state.kind == ComposerSuggestionKind::At
            && state.view == ComposerPopoverView::Categories
            && state.query.is_empty()
        {
            let mut items = self.composer_setting_items(tab_id, cx);
            items.extend([
                ComposerPopoverItem::Category(ComposerPopoverView::Skills),
                ComposerPopoverItem::Category(ComposerPopoverView::Files),
                ComposerPopoverItem::Category(ComposerPopoverView::Sessions),
            ]);
            if self.has_issue_mentions(tab_id, cx) {
                items.push(ComposerPopoverItem::Category(ComposerPopoverView::Issues));
            }
            return items;
        }

        let query = composer_view_query(
            matches!(
                state.view,
                ComposerPopoverView::Runtime
                    | ComposerPopoverView::Model
                    | ComposerPopoverView::Reasoning
            ),
            &state.query,
            &state.setting_filter,
        )
        .trim()
        .to_lowercase();
        if state.kind == ComposerSuggestionKind::At {
            let Some(profile) = self.profile_for_tab(tab_id, cx) else {
                return Vec::new();
            };
            match state.view {
                ComposerPopoverView::Runtime => {
                    let cloud_chosen = self.cloud_chosen(tab_id, cx);
                    return self
                        .agents
                        .read(cx)
                        .available_executors()
                        .into_iter()
                        .filter(|executor| runtime_options::offered(*executor, cloud_chosen))
                        .filter(|executor| {
                            query.is_empty()
                                || runtime_options::runtime_label(*executor)
                                    .to_lowercase()
                                    .contains(&query)
                        })
                        .map(ComposerPopoverItem::RuntimeOption)
                        .collect();
                }
                ComposerPopoverView::Model => {
                    return self
                        .agents
                        .read(cx)
                        .runtime_models()
                        .into_iter()
                        .filter(|model| model.executor == profile.executor)
                        .filter(|model| {
                            query.is_empty()
                                || model.label.to_lowercase().contains(&query)
                                || model.value.to_lowercase().contains(&query)
                                || model.description.as_ref().is_some_and(|description| {
                                    description.to_lowercase().contains(&query)
                                })
                        })
                        .map(ComposerPopoverItem::ModelOption)
                        .collect();
                }
                ComposerPopoverView::Reasoning => {
                    return runtime_options::reasoning_options(
                        profile,
                        &self.agents.read(cx).runtime_models(),
                    )
                    .into_iter()
                    .filter(|effort| {
                        query.is_empty()
                            || runtime_options::reasoning_label(Some(effort))
                                .to_lowercase()
                                .contains(&query)
                    })
                    .map(ComposerPopoverItem::ReasoningOption)
                    .collect();
                }
                _ => {}
            }
        }
        let include_skills = state.kind == ComposerSuggestionKind::Skill
            || matches!(
                state.view,
                ComposerPopoverView::Categories | ComposerPopoverView::Skills
            );
        let include_sessions = state.kind == ComposerSuggestionKind::At
            && matches!(
                state.view,
                ComposerPopoverView::Categories | ComposerPopoverView::Sessions
            );
        let include_files = state.kind == ComposerSuggestionKind::At
            && matches!(
                state.view,
                ComposerPopoverView::Categories | ComposerPopoverView::Files
            );
        let mut items = Vec::new();
        if state.kind == ComposerSuggestionKind::At && state.view == ComposerPopoverView::Categories
        {
            items.extend(self.composer_setting_items(tab_id, cx).into_iter().filter(|item| {
                matches!(item, ComposerPopoverItem::SettingCategory { label, .. } if label.to_lowercase().contains(&query))
            }));
        }
        if include_skills {
            items.extend(
                state
                    .skills
                    .iter()
                    .filter(|skill| skill_matches_query(skill, &query))
                    .cloned()
                    .map(ComposerPopoverItem::Skill),
            );
        }
        if include_sessions {
            let project_id = self.composer_project_context(tab_id, cx).0;
            let matches = self.composer_session_matcher.borrow_mut().matches(
                &self.sessions.read(cx).display_tasks(),
                project_id,
                &query,
            );
            items.extend(matches.iter().map(ComposerPopoverItem::Session));
        }
        if include_files {
            items.extend(state.files.iter().cloned().map(ComposerPopoverItem::File));
        }
        if state.kind == ComposerSuggestionKind::At {
            // Among files and sessions only the best few; the category lists
            // every issue that matches.
            let limit = match state.view {
                ComposerPopoverView::Categories if !query.is_empty() => crate::issues::MENTION_ROWS,
                ComposerPopoverView::Issues => crate::issues::FETCH_LIMIT,
                _ => 0,
            };
            items.extend(
                self.issue_mentions(tab_id, &query, limit, cx)
                    .into_iter()
                    .map(|issue| ComposerPopoverItem::Issue(Box::new(issue))),
            );
        }
        items
    }

    pub(super) fn activate_composer_popover_item(
        &mut self,
        tab_id: TabId,
        item: ComposerPopoverItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(composer) = self.composers.get(&tab_id).cloned() else {
            return;
        };
        let text = composer.read(cx).content().to_string();
        self.activate_composer_popover_item_with_text(tab_id, item, text, cx);
        self.focus_composer_setting_search(tab_id, window, cx);
    }

    pub(super) fn activate_composer_popover_item_with_text(
        &mut self,
        tab_id: TabId,
        item: ComposerPopoverItem,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(view) = match &item {
            ComposerPopoverItem::Category(view) => Some(*view),
            ComposerPopoverItem::SettingCategory { view, .. } => Some(*view),
            _ => None,
        } {
            if matches!(
                view,
                ComposerPopoverView::Model | ComposerPopoverView::Runtime
            ) {
                self.api.request_agent_models_refresh();
            }
            self.ensure_composer_setting_search(tab_id, cx);
            if let Some(state) = self.composer_popovers.get_mut(&tab_id) {
                state.view = view;
                state.query.clear();
                state.setting_filter.clear();
                state.active_index = 0;
            }
            if let Some(input) = self.composer_setting_search_inputs.get(&tab_id).cloned() {
                cx.defer(move |cx| input.update(cx, |input, cx| input.set_content("", cx)));
            }
            cx.notify();
            return;
        }

        let Some((kind, replace_trigger, trigger_range)) =
            self.composer_popovers.get(&tab_id).map(|state| {
                (
                    state.kind,
                    state.replace_trigger,
                    state.trigger_range.clone(),
                )
            })
        else {
            return;
        };
        let Some(composer) = self.composers.get(&tab_id).cloned() else {
            return;
        };
        let inserts_atom = matches!(
            &item,
            ComposerPopoverItem::Skill(_)
                | ComposerPopoverItem::Session(_)
                | ComposerPopoverItem::File(_)
        );
        let (replacement_text, replacement_cursor, atom_anchor) = if replace_trigger {
            let (replacement, cursor) = trigger_range
                .filter(|range| range.end <= text.len())
                .map_or_else(
                    || {
                        let replacement = if inserts_atom {
                            remove_composer_trigger(&text, kind)
                        } else {
                            composer_trigger_at(&text, text.len())
                                .map(|(_, _, range)| {
                                    remove_composer_setting_trigger(&text, range).0
                                })
                                .unwrap_or_else(|| text.clone())
                        };
                        let cursor = replacement.len();
                        (replacement, cursor)
                    },
                    |range| {
                        if inserts_atom {
                            replace_composer_trigger_range(&text, range)
                        } else {
                            remove_composer_setting_trigger(&text, range)
                        }
                    },
                );
            let anchor = cursor.saturating_sub(1);
            (replacement, cursor, anchor)
        } else if inserts_atom {
            let cursor = composer.read(cx).selected_byte_range().end;
            insert_composer_atom_space(&text, cursor)
        } else {
            let cursor = text.len();
            (text, cursor, cursor)
        };
        let mut draft = self
            .stored_draft(tab_id)
            .unwrap_or_else(|| StoredPromptDraft::plain_text("", self.now_millis()));
        draft.set_text_content(&replacement_text, self.now_millis());
        let mut setting_selection = false;
        match item {
            ComposerPopoverItem::Skill(skill) => {
                draft.add_skill_at(atom_anchor, skill.id, skill.name, self.now_millis());
            }
            ComposerPopoverItem::Session(task) => {
                draft.add_session_at(
                    atom_anchor,
                    task.id.to_string(),
                    task.branch.clone(),
                    task.title.clone(),
                    self.now_millis(),
                );
            }
            ComposerPopoverItem::File(file) => {
                draft.add_file_at(
                    atom_anchor,
                    file.path,
                    file.is_file,
                    None,
                    self.now_millis(),
                );
            }
            ComposerPopoverItem::RuntimeOption(executor) => {
                setting_selection = true;
                if !self.executor_locks(tab_id, cx).runtime_locked {
                    let current = self.profile_for_tab(tab_id, cx).cloned();
                    let global = self.agents.read(cx).global_executor_profile().cloned();
                    if let Some(current) = current {
                        let next = if current.executor == executor {
                            current
                        } else {
                            ExecutorProfileId {
                                executor,
                                variant: global
                                    .as_ref()
                                    .filter(|profile| profile.executor == executor)
                                    .and_then(|profile| profile.variant.clone()),
                                model: None,
                                reasoning_effort: None,
                                speed: None,
                            }
                        };
                        self.session_profile_overrides.insert(tab_id, next);
                    }
                }
            }
            ComposerPopoverItem::ModelOption(model) => {
                setting_selection = true;
                let locks = self.executor_locks(tab_id, cx);
                if let Some(current) = self.profile_for_tab(tab_id, cx).cloned() {
                    let global = self
                        .agents
                        .read(cx)
                        .global_executor_profile()
                        .cloned()
                        .unwrap_or_else(|| current.clone());
                    self.session_profile_overrides.insert(
                        tab_id,
                        runtime_options::select_model(&current, &global, &model, locks),
                    );
                }
            }
            ComposerPopoverItem::ReasoningOption(effort) => {
                setting_selection = true;
                if let Some(profile) = self.profile_override_for_tab(tab_id, cx) {
                    profile.reasoning_effort = Some(effort);
                }
            }
            ComposerPopoverItem::Issue(issue) => {
                // An issue rides as a chip at the top of the composer, not
                // as an inline atom: its context is added when sending.
                self.attach_issue(tab_id, *issue, cx);
            }
            ComposerPopoverItem::Category(_) | ComposerPopoverItem::SettingCategory { .. } => {
                unreachable!()
            }
        }
        let inline_atoms = Self::composer_inline_atoms(&draft);
        self.save_composer_draft(tab_id, draft);
        if setting_selection {
            if let Some(state) = self.composer_popovers.get_mut(&tab_id) {
                state.view = ComposerPopoverView::Categories;
                state.query.clear();
                state.active_index = 0;
                state.loading = false;
                state.replace_trigger = false;
            }
        } else {
            self.composer_popovers.remove(&tab_id);
        }
        cx.defer(move |cx| {
            composer.update(cx, |input, cx| {
                input.set_content_with_cursor_as_edit(replacement_text, replacement_cursor, cx);
                input.set_inline_atoms(inline_atoms, cx);
            });
        });
        cx.notify();
    }

    pub(super) fn handle_composer_submit(
        &mut self,
        tab_id: TabId,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(state) = self.composer_popovers.get(&tab_id) {
            let items = self.composer_popover_items(tab_id, cx);
            if !items.is_empty() {
                let active_index = state.active_index.min(items.len() - 1);
                self.activate_composer_popover_item_with_text(
                    tab_id,
                    items[active_index].clone(),
                    text,
                    cx,
                );
                self.focus_composer_setting_search(tab_id, window, cx);
                return false;
            }
        }
        self.submit_tab_composer(tab_id, text, cx)
    }

    pub(super) fn handle_composer_popover_key(
        &mut self,
        tab_id: TabId,
        key: &str,
        input_text: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.composer_popovers.contains_key(&tab_id) {
            return false;
        }
        let items = self.composer_popover_items(tab_id, cx);
        match key {
            "up" | "arrowup" if !items.is_empty() => {
                let state = self.composer_popovers.get_mut(&tab_id).unwrap();
                state.active_index = state.active_index.saturating_sub(1);
                self.composer_popover_reveal_active.set(true);
                cx.notify();
                true
            }
            "down" | "arrowdown" if !items.is_empty() => {
                let state = self.composer_popovers.get_mut(&tab_id).unwrap();
                state.active_index = (state.active_index + 1).min(items.len() - 1);
                self.composer_popover_reveal_active.set(true);
                cx.notify();
                true
            }
            "enter" | "return" | "tab" if !items.is_empty() => {
                let active_index = self.composer_popovers[&tab_id]
                    .active_index
                    .min(items.len() - 1);
                if let Some(text) = input_text {
                    self.activate_composer_popover_item_with_text(
                        tab_id,
                        items[active_index].clone(),
                        text.to_string(),
                        cx,
                    );
                    self.focus_composer_setting_search(tab_id, window, cx);
                } else {
                    self.activate_composer_popover_item(
                        tab_id,
                        items[active_index].clone(),
                        window,
                        cx,
                    );
                }
                true
            }
            "escape" => {
                let go_back = self.composer_popovers.get(&tab_id).is_some_and(|state| {
                    state.kind == ComposerSuggestionKind::At
                        && state.view != ComposerPopoverView::Categories
                });
                if go_back {
                    let state = self.composer_popovers.get_mut(&tab_id).unwrap();
                    state.view = ComposerPopoverView::Categories;
                    state.active_index = 0;
                } else {
                    self.composer_popovers.remove(&tab_id);
                }
                self.focus_composer_setting_search(tab_id, window, cx);
                cx.notify();
                true
            }
            _ => false,
        }
    }

    /// Starts this window's shared UI work once it is visible: the
    /// housekeeping and feed loops over the services the host runs for it.
    /// Later calls do nothing.
    pub fn start_services(&mut self, cx: &mut Context<Self>) {
        self.start_dictation_events(cx);
        if self.services_started {
            return;
        }
        self.services_started = true;
        self.hydration = HydrationState::LoadingMetadata;
        // Every restored, visible task pane re-establishes its own log follow
        // before backend readiness; split panes must hydrate independently.
        for task_id in self
            .workspace
            .layout
            .leaves()
            .into_iter()
            .filter_map(|leaf| match leaf.active_tab().map(|tab| &tab.kind) {
                Some(TabKind::Session {
                    task_id: Some(task_id),
                    ..
                }) => Some(*task_id),
                _ => None,
            })
        {
            self.api.select_task(task_id);
        }
        self.sync_active_task_from_tab(cx);
        cx.notify();

        // Low-frequency housekeeping remains timer-driven because these
        // platform bridges do not yet expose a shared wakeup primitive. The
        // backend UI feed is handled by the event-driven task below so live
        // conversation and lifecycle updates are no longer capped at 10 Hz,
        // and what child surfaces report reaches the shell when it arrives
        // (`ChroShell::surface_slot`).
        let housekeeping_api = self.api.clone();
        cx.spawn(async move |shell, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(100))
                    .await;
                let _profile = crate::metrics::idle::scope("housekeeping");
                if !shell
                    .update(cx, |shell, cx| {
                        if shell.window_closed {
                            return false;
                        }
                        shell.apply_pending_file_reveals(cx);
                        shell.sync_file_change_bases(cx);
                        shell.api.sync_workspace_tree_subscription(
                            if shell.workspace.chrome.right_dock.active_panel
                                == Some(RightDockPanel::FileTree)
                                && !shell.workspace.chrome.right_dock.collapsed
                            {
                                shell.active_workspace_scope(cx)
                            } else {
                                None
                            },
                        );
                        shell.apply_deep_links(cx);
                        shell.refresh_tray(cx);
                        true
                    })
                    .is_ok_and(|registered| registered)
                {
                    break;
                }
                let (review_scope, review_diffs_visible, run_diff) =
                    match shell.read_with(cx, |shell, cx| {
                        (
                            shell.active_review_scope(cx),
                            shell.review_diffs_visible(),
                            match shell.workspace.layout.active_tab().map(|tab| &tab.kind) {
                                Some(TabKind::Diff { run_id }) => Some(*run_id),
                                // An open worktree file marks its changes against this diff.
                                Some(TabKind::File {
                                    task_run_id: Some(run_id),
                                    ..
                                }) => Some(*run_id),
                                _ => match shell.active_workspace_scope(cx) {
                                    Some(backend_protocol::WorkspaceScope::Run(run_id))
                                        if shell.workspace.chrome.right_dock.active_panel
                                            == Some(RightDockPanel::FileTree) =>
                                    {
                                        Some(run_id)
                                    }
                                    _ => None,
                                },
                            },
                        )
                    }) {
                        Ok(state) => state,
                        Err(_) => break,
                    };
                housekeeping_api.set_review_subscription(review_scope);
                housekeeping_api.set_review_diffs_visible(review_diffs_visible);
                housekeeping_api.set_run_diff_subscription(run_diff);
            }
        })
        .detach();

        let feed_api = self.api.clone();
        cx.spawn(async move |shell, cx| loop {
            let last_revision = match shell.read_with(cx, |shell, _| shell.feed.revision()) {
                Ok(revision) => revision,
                Err(_) => break,
            };
            feed_api.wait_for_ui_feed_change(last_revision).await;
            cx.background_executor()
                .timer(UI_FEED_COALESCE_WINDOW)
                .await;
            let _profile = crate::metrics::idle::scope("ui-feed");
            if !shell
                .update(cx, |shell, cx| {
                    if shell.window_closed {
                        return false;
                    }
                    // A stale/coalesced notification can wake the waiter
                    // after the current revision was already drained; then
                    // there is nothing to apply and no render to schedule.
                    if let Some(feed) = shell.feed.take() {
                        shell.apply_ui_feed(feed, cx);
                    }
                    true
                })
                .is_ok_and(|registered| registered)
            {
                tracing::debug!(target: "ui-feed", "workspace window closed while awaiting UI feed");
                break;
            }
        })
        .detach();
    }
}

impl ChroShell {
    /// The window's service bridge, which the host's drivers attach to.
    pub fn api(&self) -> SharedApiState {
        self.api.clone()
    }
}

#[cfg(test)]
mod submission_tests {
    use std::rc::Rc;

    use super::super::test_host::{open_fixture_project, open_window};
    use super::*;
    use crate::accessibility::AccessibilityAction;

    /// The composer's text and the values the published text fields report.
    fn composer_state(
        shell: &Entity<ChroShell>,
        tab: TabId,
        cx: &mut gpui::VisualTestContext,
    ) -> (String, Vec<String>) {
        cx.update(|window, cx| {
            let shell = shell.read(cx);
            let text = shell.composers[&tab].read(cx).content().to_owned();
            let values = shell
                .accessibility_snapshot(window, cx)
                .update()
                .nodes
                .iter()
                .filter(|(_, node)| {
                    matches!(
                        node.role(),
                        accesskit::Role::TextInput | accesskit::Role::MultilineTextInput
                    )
                })
                .filter_map(|(_, node)| node.value().map(str::to_owned))
                .collect();
            (text, values)
        })
    }

    /// Every way to send from a composer leaves it empty: its own send
    /// button and Enter, a card's button, dictation, and assistive
    /// technology pressing send.
    #[gpui::test]
    fn sending_from_the_project_composer_by_assistive_technology_empties_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        let tab = cx.update(|_, cx| {
            let shell = shell.read(cx);
            let tab = shell.active_surface_tab().expect("the project's Home tab");
            assert!(matches!(tab.kind, TabKind::Overview), "{:?}", tab.kind);
            tab.id
        });
        cx.update(|_, cx| {
            let composer = shell.read(cx).composers[&tab].clone();
            composer.update(cx, |input, cx| {
                input.set_content("Add a line to notes.txt", cx)
            });
        });
        cx.run_until_parked();
        let (text, values) = composer_state(&shell, tab, cx);
        assert_eq!(text, "Add a line to notes.txt");
        assert!(
            values
                .iter()
                .any(|value| value == "Add a line to notes.txt"),
            "the composer's node reports what it holds: {values:?}"
        );
        cx.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.perform_accessibility_action(
                    AccessibilityAction {
                        control: format!("composer.submit:{tab}"),
                        action: accesskit::Action::Click,
                        value: None,
                    },
                    window,
                    cx,
                )
            })
        });
        let (text, values) = composer_state(&shell, tab, cx);
        assert_eq!(text, "", "the sent prompt left the composer");
        assert!(
            !values.iter().any(|value| value.contains("Add a line")),
            "no text field reports the sent prompt: {values:?}"
        );
    }

    /// The `@` popover's session list with thousands of sessions builds a
    /// screenful of rows, and moving the selection to the last one reveals it.
    #[gpui::test]
    fn the_session_suggestions_build_only_the_rows_in_view(cx: &mut gpui::TestAppContext) {
        const SESSIONS: usize = 5_000;
        let row = |index: usize| -> &'static str {
            Box::leak(format!("composer-popover-row-{index}").into_boxed_str())
        };
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        let project = open_fixture_project(&shell, cx);
        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let tab = shell.active_surface_tab().expect("the Home tab").id;
                let tasks = (0..SESSIONS)
                    .map(|index| {
                        let mut task = optimistic_new_task_row(
                            TabId(uuid::Uuid::from_u128(index as u128 + 1)),
                            project,
                            format!("Session {index:05}"),
                            chrono::Utc::now(),
                        );
                        task.sort_order = index as i32;
                        task
                    })
                    .collect();
                shell
                    .sessions
                    .update(cx, |sessions, cx| sessions.list_tasks(tasks, cx));
                // The popover offers nothing until the tab has an agent.
                shell.session_profile_overrides.insert(
                    tab,
                    ExecutorProfileId {
                        executor: BaseCodingAgent::ClaudeCode,
                        variant: None,
                        model: None,
                        reasoning_effort: None,
                        speed: None,
                    },
                );
                shell.composer_popovers.insert(
                    tab,
                    ComposerPopoverState {
                        kind: ComposerSuggestionKind::At,
                        query: String::new(),
                        setting_filter: String::new(),
                        trigger_range: Some(0..1),
                        view: ComposerPopoverView::Sessions,
                        active_index: 0,
                        generation: 1,
                        loading: false,
                        skills: Vec::new(),
                        files: Vec::new(),
                        error: None,
                        replace_trigger: true,
                    },
                );
                shell.notify_region(super::super::regions::Region::Composer(tab), cx);
            })
        });
        cx.run_until_parked();
        assert_eq!(
            cx.update(|_, cx| {
                let shell = shell.read(cx);
                let tab = shell.active_surface_tab().expect("the Home tab").id;
                shell.composer_popover_items(tab, cx).len()
            }),
            SESSIONS,
            "every session is suggested"
        );
        assert!(
            cx.debug_bounds(row(0)).is_some(),
            "the first session is shown"
        );
        assert!(
            cx.debug_bounds(row(40)).is_none(),
            "rows past the popover's height are not built"
        );
        assert!(cx.debug_bounds(row(SESSIONS - 1)).is_none());

        cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let tab = shell.active_surface_tab().expect("the Home tab").id;
                shell.composer_popovers.get_mut(&tab).unwrap().active_index = SESSIONS - 1;
                shell.composer_popover_reveal_active.set(true);
                shell.notify_region(super::super::regions::Region::Composer(tab), cx);
            })
        });
        cx.run_until_parked();
        // The scroll request is applied while the list lays out; the next
        // frame paints the rows it scrolled to.
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds(row(SESSIONS - 1)).is_some(),
            "the selected last session is scrolled into view"
        );
        assert!(cx.debug_bounds(row(0)).is_none());
    }
}
