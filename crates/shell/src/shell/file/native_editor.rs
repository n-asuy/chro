//! Native Markdown host integration. Durability and external reconciliation use
//! the same coordinator as other text files; the native view owns input state.

use super::*;
use editor_view::native::{NativeDocumentChange, NativeEditorEvent, NativeMarkdownEditor};

impl ChroShell {
    /// Pushes each native editor, and its Changes view, the base it
    /// compares against.
    pub(in crate::shell) fn sync_native_change_bases(&mut self, cx: &mut Context<Self>) {
        let native_bases = self
            .file_native_editors
            .keys()
            .map(|resource| (resource.clone(), self.file_change_base(resource, cx)))
            .collect::<Vec<_>>();
        for (resource, base) in native_bases {
            let native = self
                .file_native_editors
                .get_mut(&resource)
                .expect("existing native editor");
            native
                .view
                .update(cx, |editor, cx| editor.set_change_base(base.as_deref(), cx));
            if let (Some((view, previous)), Some(base)) = (&mut native.changes, base) {
                if *previous != base {
                    view.update(cx, |editor, cx| editor.set_content(&base, cx));
                    *previous = base;
                }
            }
        }
    }

    pub(super) fn ensure_native_markdown_editors(&mut self, cx: &mut Context<Self>) {
        let sources = self
            .documents
            .read(cx)
            .documents()
            .iter()
            .filter_map(|(resource, state)| {
                if !is_markdown_path(&resource.relative_path) {
                    return None;
                }
                let FileDocumentState::Ready(file) = state else {
                    return None;
                };
                let editor = self.file_editor_sessions.get(resource);
                let revision = editor.map(|editor| editor.doc().buffer.revision());
                let external_revision = file.revision.clone().or_else(|| file.modified_at.clone());
                if self
                    .file_native_editors
                    .get(resource)
                    .is_some_and(|native| {
                        native.revision == revision && native.external_revision == external_revision
                    })
                {
                    return None;
                }
                Some((
                    resource.clone(),
                    editor
                        .map(|editor| editor.doc().buffer.content())
                        .unwrap_or_else(|| file.content.clone()),
                    revision,
                    external_revision,
                    editor.is_none(),
                ))
            })
            .collect::<Vec<_>>();
        for (resource, content, revision, external_revision, read_only) in sources {
            if let Some(native) = self.file_native_editors.get_mut(&resource) {
                native
                    .view
                    .update(cx, |editor, cx| editor.set_content(&content, cx));
                native.revision = revision;
                native.external_revision = external_revision;
                continue;
            }
            let view = cx.new(|cx| NativeMarkdownEditor::new(&content, read_only, cx));
            if self.backend_ready() {
                let asset_resource = resource.clone();
                view.update(cx, |editor, _| {
                    editor.set_image_resolver(Rc::new(move |target| {
                        native_image_url(
                            ui_core::host::BACKEND_RESOURCE_ORIGIN,
                            &asset_resource,
                            target,
                        )
                    }))
                });
            }
            let event_resource = resource.clone();
            let subscription = cx.subscribe(&view, move |shell, _, event, cx| match event {
                NativeEditorEvent::Changed(content) => {
                    shell.native_file_editor_changed(event_resource.clone(), content.clone(), cx)
                }
                NativeEditorEvent::Find => {
                    shell
                        .pending_codemirror_find_requests
                        .insert(event_resource.clone());
                    cx.notify();
                }
                NativeEditorEvent::FindUpdated {
                    query,
                    matches,
                    active,
                } => {
                    if let Some(find) = shell.file_editor_finds.get_mut(&event_resource) {
                        if find.open && find.input.read(cx).content().trim() == query.as_str() {
                            let previous = (find.model.matches().len(), find.model.active_index());
                            find.model.adopt_matches(query, matches.clone(), *active);
                            if previous != (find.model.matches().len(), find.model.active_index()) {
                                cx.notify();
                            }
                        }
                    }
                }
                NativeEditorEvent::Save => shell.save_file_editor_now(event_resource.clone(), cx),
                NativeEditorEvent::Link(path) => {
                    if shell.is_edge() {
                        if path.starts_with("http://")
                            || path.starts_with("https://")
                            || path.starts_with("mailto:")
                        {
                            if let Err(error) = crate::external_navigation::open(cx, path) {
                                shell.session_cards.side_panel.notice = Some(error);
                            }
                        } else {
                            let decoded =
                                percent_encoding::percent_decode_str(path).decode_utf8_lossy();
                            let absolute = Path::new(&event_resource.relative_path)
                                .parent()
                                .unwrap_or(Path::new("/"))
                                .join(decoded.split('#').next().unwrap_or_default());
                            let run = match event_resource.scope {
                                backend_protocol::WorkspaceScope::Run(run) => Some(run),
                                _ => None,
                            };
                            shell.edge_follow_panel_link(
                                absolute.to_string_lossy().to_string(),
                                run,
                                cx,
                            );
                        }
                        return;
                    }
                    if path.starts_with("https://")
                        || path.starts_with("http://")
                        || path.starts_with("mailto:")
                    {
                        shell.open_external_url(path, cx);
                    } else if editor_markdown_link_name(path).is_some() {
                        shell.open_editor_internal_link(event_resource.clone(), path.clone(), cx);
                    } else if let Some(path) =
                        resolve_editor_workspace_path(&event_resource.relative_path, path)
                    {
                        shell.open_workspace_file(event_resource.scope, path, cx);
                    }
                }
            });
            self.file_native_editors.insert(
                resource,
                FileNativeEditorSession {
                    view,
                    revision,
                    external_revision,
                    changes: None,
                    _subscription: subscription,
                },
            );
        }
    }

    fn native_file_editor_changed(
        &mut self,
        resource: FileResourceKey,
        change: NativeDocumentChange,
        cx: &mut Context<Self>,
    ) {
        if change.inline.is_none() {
            self.file_editor_changed(resource, change.snapshot.to_string(), cx);
            return;
        }
        let Some(session) = self.file_editor_sessions.get(&resource) else {
            return;
        };
        let revision = {
            let mut document = session.doc();
            document
                .buffer
                .adopt_native_snapshot(change.snapshot.clone());
            document.buffer.revision()
        };
        if let Some(native) = self.file_native_editors.get_mut(&resource) {
            native.revision = Some(revision);
        }
        if let Some(frontmatter) = self.file_views.frontmatter_editors.get_mut(&resource) {
            frontmatter
                .document
                .adopt_body_snapshot(&change.snapshot, change.body_start);
            frontmatter.source_revision = revision;
        }
        self.sync_file_editor_tab_dirty(&resource);
        if let Some(query) = self
            .file_editor_finds
            .get(&resource)
            .filter(|find| find.open)
            .map(|find| find.input.read(cx).content().to_owned())
        {
            self.update_file_editor_find_internal(resource.clone(), query, false, cx);
        }
        if self.active_file_resource().as_ref() == Some(&resource) {
            self.schedule_file_editor_autosave(&resource, cx);
        } else {
            self.save_file_editor_now(resource, cx);
        }
        cx.notify();
    }

    pub(in crate::shell) fn native_markdown_content(
        &self,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let native = self.file_native_editors.get(resource)?;
        let source =
            native.changes.is_some() || self.file_views.frontmatter_source.contains(resource);
        let note_dir = self
            .local_file_resource_path(resource, cx)
            .and_then(|path| path.parent().map(std::path::Path::to_path_buf));
        let dark = p::is_dark();
        native.view.update(cx, |editor, cx| {
            editor.set_presentation(dark, source, note_dir, cx)
        });
        Some(Self::native_edit_surface(native.view.clone()))
    }
    pub(in crate::shell) fn native_edit_surface(view: Entity<NativeMarkdownEditor>) -> AnyElement {
        let undo = view.clone();
        let redo = view.clone();
        let cut = view.clone();
        let copy = view.clone();
        let paste = view.clone();
        let select = view.clone();
        div()
            .size_full()
            .on_action(move |_: &crate::prompt_input::Undo, _, cx| {
                undo.update(cx, |editor, cx| editor.undo(false, cx));
                cx.stop_propagation();
            })
            .on_action(move |_: &crate::prompt_input::Redo, _, cx| {
                redo.update(cx, |editor, cx| editor.undo(true, cx));
                cx.stop_propagation();
            })
            .on_action(move |_: &crate::prompt_input::Cut, _, cx| {
                cut.update(cx, |editor, cx| editor.cut(cx));
                cx.stop_propagation();
            })
            .on_action(move |_: &crate::prompt_input::Copy, _, cx| {
                copy.update(cx, |editor, cx| editor.copy(cx));
                cx.stop_propagation();
            })
            .on_action(move |_: &crate::prompt_input::Paste, _, cx| {
                paste.update(cx, |editor, cx| editor.paste(cx));
                cx.stop_propagation();
            })
            .on_action(move |_: &crate::prompt_input::SelectAll, _, cx| {
                select.update(cx, |editor, cx| editor.select_all(cx));
                cx.stop_propagation();
            })
            .child(view)
            .into_any_element()
    }
}

fn native_image_url(base: &str, resource: &FileResourceKey, target: &str) -> Option<String> {
    if target.starts_with("https://")
        || target.starts_with("http://")
        || target.starts_with("data:")
    {
        return Some(target.to_string());
    }
    let decoded = percent_encoding::percent_decode_str(target)
        .decode_utf8()
        .ok()?;
    let path = resolve_editor_workspace_path(&resource.relative_path, &decoded)?;
    if let Some(root) = &resource.workspace_root {
        backend_protocol::client::workspace_asset_file_url(base, root, &path).ok()
    } else {
        let scope = match resource.scope {
            backend_protocol::WorkspaceScope::Project(id) => {
                backend_protocol::GitScope::Project(id)
            }
            backend_protocol::WorkspaceScope::Run(id) => backend_protocol::GitScope::Run(id),
        };
        backend_protocol::client::scoped_asset_file_url(base, scope, &path).ok()
    }
}
