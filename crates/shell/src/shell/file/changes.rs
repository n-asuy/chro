//! Change markers and the Changes view of an open file. Both compare the file
//! against the base version its scope's diff tab shows.

use super::surface_events::SurfaceSource;
use super::*;

impl ChroShell {
    pub(super) fn file_change_base(&self, resource: &FileResourceKey, cx: &App) -> Option<String> {
        if !self.file_editor_sessions.contains_key(resource)
            || (!self.file_codemirror_sessions.contains_key(resource)
                && !self.has_native_editor(resource))
        {
            return None;
        }
        let git_scope = match resource.scope {
            backend_protocol::WorkspaceScope::Project(project_id) => {
                backend_protocol::GitScope::Project(project_id)
            }
            backend_protocol::WorkspaceScope::Run(run_id) => {
                backend_protocol::GitScope::Run(run_id)
            }
        };
        let review = self.workspace_store.read(cx).reviews().state(git_scope)?;
        let (diffs, loading) = match resource.scope {
            backend_protocol::WorkspaceScope::Run(_) => (
                &review.live_run_diffs,
                review.live_diff_state != crate::review_state::ReviewLiveDiffState::Connected,
            ),
            backend_protocol::WorkspaceScope::Project(_) => (
                &review.snapshot.working_diffs,
                review.load_state != crate::review_state::ReviewLoadState::Ready,
            ),
        };
        let disk_text = match self.documents.read(cx).get(resource) {
            Some(FileDocumentState::Ready(file)) => Some(file.content.as_str()),
            _ => None,
        };
        crate::diff_model::change_base_text(
            crate::diff_model::resolve_change_base(&resource.relative_path, diffs, loading),
            disk_text,
        )
    }

    pub(super) fn file_has_changes(&self, resource: &FileResourceKey, cx: &App) -> bool {
        self.file_change_base(resource, cx)
            .zip(self.file_editor_sessions.get(resource))
            .is_some_and(|(base, editor)| base != editor.doc().buffer.content())
    }

    /// Whether the Changes view has taken the place of the file's editor.
    pub(super) fn file_changes_shown(&self, resource: &FileResourceKey) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self
            .file_native_editors
            .get(resource)
            .is_some_and(|native| native.changes.is_some())
        {
            return true;
        }
        self.file_codemirror_sessions
            .get(resource)
            .is_some_and(|session| session.changes.is_some())
    }

    // `cx` builds and updates the native editor, which only native targets have.
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))]
    fn show_file_changes(&mut self, resource: &FileResourceKey, cx: &mut Context<Self>) -> bool {
        let Some(original) = self.file_change_base(resource, cx) else {
            return false;
        };
        let Some(text) = self
            .file_editor_sessions
            .get(resource)
            .map(|editor| editor.doc().buffer.content())
        else {
            return false;
        };
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get_mut(resource) {
            let view =
                cx.new(|cx| editor_view::native::NativeMarkdownEditor::new(&original, true, cx));
            native.changes = Some((view, original));
            return true;
        }
        if !self.file_codemirror_sessions.contains_key(resource) {
            return false;
        }
        let native_view = self.surface_slot(SurfaceSource::CodeMirror(
            resource.clone(),
            CodeMirrorSurface::Changes,
        ));
        let Some(session) = self.file_codemirror_sessions.get_mut(resource) else {
            return false;
        };
        session.changes = Some(FileChangesView {
            native_view,
            ready: false,
            initial_text: text,
            initial_original: original.clone(),
            sent_original: original,
        });
        true
    }

    pub(super) fn toggle_file_changes(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get_mut(&resource) {
            if native.changes.take().is_none() {
                self.show_file_changes(&resource, cx);
            }
            cx.notify();
            return;
        }
        let shown = self
            .file_codemirror_sessions
            .get_mut(&resource)
            .and_then(|session| session.changes.take())
            .is_some();
        if shown {
            self.ensure_file_frontmatter_editors(cx);
        } else {
            self.show_file_changes(&resource, cx);
        }
        cx.notify();
    }

    /// Open a file straight in its Changes view. The file may still be loading,
    /// so the request waits for its editor and its base.
    pub(super) fn open_file_changes(&mut self, resource: FileResourceKey, cx: &mut Context<Self>) {
        self.open_workspace_file(resource.scope, resource.relative_path.clone(), cx);
        if !self.show_file_changes(&resource, cx) {
            self.pending_file_changes.insert(resource);
        }
        cx.notify();
    }

    /// Push each page the base it should compare against. Runs on the
    /// housekeeping tick: the base moves with the diff stream and with saves,
    /// neither of which passes through the editor.
    pub(super) fn sync_file_change_bases(&mut self, cx: &mut Context<Self>) {
        let _profile = crate::metrics::idle::detail("housekeeping.change-bases");
        #[cfg(not(target_arch = "wasm32"))]
        self.sync_native_change_bases(cx);
        let pending = self
            .pending_file_changes
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        for resource in pending {
            if self.show_file_changes(&resource, cx) {
                self.pending_file_changes.remove(&resource);
            }
        }
        let bases = self
            .file_codemirror_sessions
            .keys()
            .map(|resource| (resource.clone(), self.file_change_base(resource, cx)))
            .collect::<Vec<_>>();
        for (resource, base) in bases {
            let differs = self.file_has_changes(&resource, cx);
            let Some(session) = self.file_codemirror_sessions.get_mut(&resource) else {
                continue;
            };
            if session.ready && session.sent_change_base.as_ref() != Some(&base) {
                evaluate_codemirror_command(
                    &session.native_view,
                    serde_json::json!({ "name": "set-change-base", "value": base }),
                );
                session.sent_change_base = Some(base.clone());
            }
            if session.frontmatter_ready {
                evaluate_codemirror_command(
                    &session.frontmatter_native_view,
                    serde_json::json!({ "name": "set-changes-available", "value": differs }),
                );
            }
            // The body view shows the document without frontmatter; compare
            // like with like.
            let body_base = base.as_deref().map(|base| {
                editor_view::FrontmatterDocument::parse(base)
                    .body
                    .to_string()
            });
            if session.frontmatter_ready
                && session.sent_frontmatter_change_base.as_ref() != Some(&body_base)
            {
                evaluate_codemirror_command(
                    &session.frontmatter_native_view,
                    serde_json::json!({ "name": "set-change-base", "value": body_base }),
                );
                session.sent_frontmatter_change_base = Some(body_base);
            }
            if let (Some(changes), Some(base)) = (&mut session.changes, base) {
                if changes.ready && changes.sent_original != base {
                    evaluate_codemirror_command(
                        &changes.native_view,
                        serde_json::json!({ "name": "set-original", "value": base }),
                    );
                    changes.sent_original = base;
                }
            }
        }
    }

    /// The button that switches a file between its editor and its Changes view.
    /// It appears only while the file differs from its base.
    pub(super) fn file_changes_toggle(
        &self,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shown = self.file_changes_shown(resource);
        let differs = || {
            let base = self.file_change_base(resource, cx)?;
            let editor = self.file_editor_sessions.get(resource)?;
            Some(base != editor.doc().buffer.content())
        };
        if !shown && differs() != Some(true) {
            return None;
        }
        let toggle_resource = resource.clone();
        Some(
            div()
                .id(SharedString::from(format!(
                    "file-changes-toggle-{}",
                    stable_text_hash(&resource.relative_path)
                )))
                .h(px(24.0))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(11.0))
                .text_color(if shown { p::text() } else { p::muted() })
                .when(shown, |button| button.bg(p::hover()))
                .hover(|style| style.bg(p::hover()).text_color(p::text()))
                .on_click(cx.listener(move |shell, _event, _window, cx| {
                    shell.toggle_file_changes(toggle_resource.clone(), cx)
                }))
                .child(icon("file-diff", 13.0, p::muted()))
                .child(self.text(T::FileChangesLabel))
                .into_any_element(),
        )
    }

    /// The whole file as a diff against its base, frontmatter included.
    pub(super) fn file_changes_content(
        &self,
        path: &str,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(native) = self.file_native_editors.get(resource) {
            let (original, _) = native.changes.as_ref()?;
            original.update(cx, |editor, cx| {
                editor.set_presentation(self.current_dark, true, None, cx)
            });
            return Some(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(40.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .px(px(16.0))
                            .child(path.to_string())
                            .children(self.file_changes_toggle(resource, cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .border_r_1()
                                    .border_color(p::card_border())
                                    .child(Self::native_edit_surface(original.clone())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .children(self.native_markdown_content(resource, cx)),
                            ),
                    )
                    .into_any_element(),
            );
        }
        let changes = self
            .file_codemirror_sessions
            .get(resource)?
            .changes
            .as_ref()?;
        let editor_config = self
            .settings
            .read(cx)
            .editor()
            .current()
            .cloned()
            .unwrap_or_default();
        let config = serde_json::to_string(&serde_json::json!({
            "content": changes.initial_text.as_str(),
            "filePath": resource.relative_path.as_str(),
            "mode": "code",
            "lineWrapping": true,
            "readOnly": !resource.is_writable(),
            "dark": self.current_dark,
            "fontSize": editor_config.font_size,
            "fontFamily": editor_config.font_family.as_deref(),
            "lineHeight": editor_config.line_height,
            "diff": { "original": changes.initial_original.as_str(), "layout": "split" },
        }))
        .ok()?;
        let native_view = changes.native_view.clone();
        let file_name = path.rsplit('/').next().unwrap_or(path).to_string();
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(40.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(16.0))
                        .border_b_1()
                        .border_color(p::card_border())
                        .bg(p::hover())
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p::text())
                                .child(file_name),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(p::muted())
                                .child(path.to_string()),
                        )
                        .children(self.file_changes_toggle(resource, cx)),
                )
                .child(
                    div()
                        .relative()
                        .w_full()
                        .min_w_0()
                        .flex_1()
                        .min_h_0()
                        .child(div().absolute().inset_0().child(
                            native_view.clone().with_role("file-surface").element(
                                ui_core::host::SurfaceSpec {
                                    kind: ui_core::host::SurfaceKind::Editor,
                                    resource: config.clone(),
                                    init_script: None,
                                    scale: 1.0,
                                    rotation_degrees: 0,
                                },
                                self.host.clone(),
                                self.surface_mount.clone(),
                            ),
                        )),
                )
                .into_any_element(),
        )
    }

    /// Native webviews cannot be clipped to a scrolled list, so a diff card
    /// never hosts an editor itself: it opens the file, or the file's editable
    /// Changes view, in a tab.
    pub(super) fn review_diff_card_actions(
        &self,
        scope: backend_protocol::GitScope,
        entry: &backend_protocol::WorkingDiffEntry,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if entry.diff.change == backend_protocol::DiffChangeKind::Deleted {
            return Vec::new();
        }
        let workspace_scope = match scope {
            backend_protocol::GitScope::Project(project_id) => {
                backend_protocol::WorkspaceScope::Project(project_id)
            }
            backend_protocol::GitScope::Run(run_id) => {
                backend_protocol::WorkspaceScope::Run(run_id)
            }
        };
        let relative_path = entry.path.trim_start_matches('/').to_string();
        let button =
            |id: &str, icon_name: &'static str, title: &'static str, cx: &Context<Self>| {
                div()
                    .id(SharedString::from(format!(
                        "{id}-{}",
                        stable_text_hash(&relative_path)
                    )))
                    .size(px(24.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(p::card_bg()))
                    .tooltip_text(cx, title, ui_core::MOTION.tooltip_delay)
                    .child(icon(icon_name, 13.0, p::muted()))
            };
        let open_path = relative_path.clone();
        let mut actions = vec![
            button("diff-card-open-file", "external-link", "Open file", cx)
                .on_click(cx.listener(move |shell, _event, _window, cx| {
                    cx.stop_propagation();
                    shell.open_workspace_file(workspace_scope, open_path.clone(), cx);
                }))
                .into_any_element(),
        ];
        let prose = editor_view::detect_document_kind(&relative_path, false)
            == editor_view::DocumentKind::Prose;
        if prose && !entry.diff.is_binary {
            if let Some(resource) = FileResourceKey::new(workspace_scope, relative_path.clone()) {
                actions.insert(
                    0,
                    button("diff-card-open-changes", "file-diff", "Edit changes", cx)
                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                            cx.stop_propagation();
                            shell.open_file_changes(resource.clone(), cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        actions
    }
}
