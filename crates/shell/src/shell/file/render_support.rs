//! Shared file-render helpers and media actions.

use super::*;

impl ChroShell {
    pub(super) fn file_frontmatter_metadata(
        &self,
        resource: &FileResourceKey,
        content: &str,
        cx: &App,
    ) -> serde_json::Value {
        let document = editor_view::FrontmatterDocument::parse(content);
        let properties = document
            .properties
            .iter()
            .map(|(key, value)| {
                let value_json = match value {
                    editor_view::FrontmatterValue::Boolean(value) => serde_json::json!(value),
                    editor_view::FrontmatterValue::ScalarList(values) => {
                        serde_json::to_value(values).unwrap_or_default()
                    }
                    _ => serde_json::json!(value.display()),
                };
                serde_json::json!({ "key": key, "kind": value.kind_label(), "value": value_json })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "saveError": self.file_editor_sessions.get(resource).and_then(|session| session.doc().last_error().map(str::to_owned)),
            "editable": resource.is_writable(),
            "changesAvailable": self.file_has_changes(resource, cx),
            "title": markdown_document_title(&resource.relative_path),
            "titleEditable": resource.is_writable() && resource.workspace_root.is_none() && matches!(resource.scope, backend_protocol::WorkspaceScope::Project(_)),
            "titleError": self.file_views.frontmatter_editors.get(resource).and_then(|session| session.title_error.as_deref()),
            "properties": properties,
            "error": document.parse_error,
            "labels": {
                "saveFailure": self.text(T::FileSaveFailure),
                "changes": self.text(T::FileChangesLabel),
                "title": self.text(T::FileDocumentTitle), "properties": self.text(T::FileProperties),
                "type": self.text(T::FilePropertyType), "text": self.text(T::FilePropertyText),
                "number": self.text(T::FilePropertyNumber), "boolean": self.text(T::FilePropertyCheckbox),
                "date": self.text(T::FilePropertyDate), "list": self.text(T::FilePropertyTags),
                "structured": self.text(T::FilePropertyStructured), "empty": self.text(T::FilePropertyEmpty),
                "addProperty": self.text(T::FilePropertyAdd), "addTag": self.text(T::FilePropertyAddTag),
                "source": self.text(T::FilePropertySource),
            }
        })
    }

    pub(super) fn open_file_externally(
        &mut self,
        resource: FileResourceKey,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.local_file_resource_path(&resource, cx) else {
            self.show_toast(
                self.ui_label(
                    "The local file path is unavailable",
                    "ローカルファイルのパスを取得できません",
                )
                .into(),
                true,
                cx,
            );
            return;
        };
        self.open_with_default_application(
            path.to_string_lossy().into_owned(),
            |shell, error, cx| {
                shell.show_toast(
                    if shell.locale() == Locale::Ja {
                        match error.strip_prefix("i/o error: ").unwrap_or(&error) {
                            "The file path must be absolute." => {
                                "ファイルのパスは絶対パスで指定してください。".into()
                            }
                            "The file is no longer available on disk." => {
                                "ファイルが見つかりません。".into()
                            }
                            _ => format!("外部アプリでファイルを開けませんでした（{error}）"),
                        }
                    } else {
                        format!("Could not open the file externally: {error}")
                    },
                    true,
                    cx,
                )
            },
            cx,
        );
    }

    pub(super) fn file_document_list_state(
        &self,
        resource: &FileResourceKey,
        count: usize,
    ) -> ListState {
        let mut states = self.file_document_list_states.borrow_mut();
        let state = states
            .entry(resource.clone())
            .or_insert_with(|| ListState::new(count, ListAlignment::Top, px(20.0)));
        if state.item_count() != count {
            state.reset(count);
        }
        state.clone()
    }

    pub(super) fn file_editor_format_button(
        &self,
        id: &'static str,
        label: &'static str,
        resource: FileResourceKey,
        command: editor_view::MarkdownCommand,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element_id = SharedString::from(format!(
            "{id}-{}",
            stable_text_hash(&resource.relative_path)
        ));
        div()
            .id(element_id)
            .h(px(24.0))
            .min_w(px(24.0))
            .px(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .text_size(px(10.5))
            .text_color(p::muted())
            .hover(|style| style.bg(p::hover()).text_color(p::text()))
            .on_click(cx.listener(move |shell, _event, window, cx| {
                shell.apply_file_editor_markdown_command(resource.clone(), command, window, cx)
            }))
            .child(label)
            .into_any_element()
    }

    pub(super) fn apply_file_media_action(
        &mut self,
        resource: FileResourceKey,
        action: FileMediaAction,
        cx: &mut Context<Self>,
    ) {
        let policy = media_zoom_policy(&resource.relative_path);
        let transform = self.file_media_viewers.entry(resource.clone()).or_default();
        let previous = *transform;
        match action {
            FileMediaAction::ZoomOut => transform.zoom_out(policy),
            FileMediaAction::ZoomIn => transform.zoom_in(policy),
            FileMediaAction::Rotate => transform.rotate_clockwise(),
            FileMediaAction::Reset => transform.reset(),
        }
        self.keep_image_point_in_place(&resource, previous, None);
        cx.notify();
    }

    /// Zooms the image around the point under the pointer.
    pub(super) fn zoom_file_image_at(
        &mut self,
        resource: FileResourceKey,
        factor: f32,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let transform = self.file_media_viewers.entry(resource.clone()).or_default();
        let previous = *transform;
        transform.zoom_to(editor_view::IMAGE_ZOOM, transform.scale * factor);
        self.keep_image_point_in_place(&resource, previous, Some(position));
        cx.notify();
    }

    /// Scrolls so the image point at `anchor` (the viewport center without one)
    /// stays where it was before the zoom.
    fn keep_image_point_in_place(
        &self,
        resource: &FileResourceKey,
        previous: editor_view::MediaViewerTransform,
        anchor: Option<Point<Pixels>>,
    ) {
        let Some(transform) = self.file_media_viewers.get(resource).copied() else {
            return;
        };
        if previous.scale == transform.scale || !is_image_path(&resource.relative_path) {
            return;
        }
        let scrolls = self.file_views.image_scrolls.borrow();
        let (Some(handle), Some(FileImageState::Ready { dimensions, .. })) =
            (scrolls.get(resource), self.file_image_states.get(resource))
        else {
            return;
        };
        let bounds = handle.bounds();
        let viewport = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let anchor = anchor.map_or((viewport.0 / 2.0, viewport.1 / 2.0), |position| {
            (
                f32::from(position.x - bounds.origin.x),
                f32::from(position.y - bounds.origin.y),
            )
        });
        let from = fitted_image_box(
            *dimensions,
            viewport,
            previous.scale,
            previous.rotation_degrees,
        );
        let to = fitted_image_box(
            *dimensions,
            viewport,
            transform.scale,
            transform.rotation_degrees,
        );
        let offset = handle.offset();
        handle.set_offset(gpui::point(
            px(-anchored_image_axis(
                viewport.0,
                f32::from(-offset.x),
                anchor.0,
                from.0,
                to.0,
            )),
            px(-anchored_image_axis(
                viewport.1,
                f32::from(-offset.y),
                anchor.1,
                from.1,
                to.1,
            )),
        ));
    }

    pub(super) fn local_file_resource_path(
        &self,
        resource: &FileResourceKey,
        cx: &App,
    ) -> Option<PathBuf> {
        let root = match resource.scope {
            backend_protocol::WorkspaceScope::Project(project_id) => self
                .sessions
                .read(cx)
                .backend_projects()
                .iter()
                .find(|project| project.id == project_id)
                .map(|project| PathBuf::from(&project.git_repo_path)),
            backend_protocol::WorkspaceScope::Run(run_id) => self
                .sessions
                .read(cx)
                .task_runs()
                .values()
                .flat_map(|state| state.runs().iter())
                .find(|run| run.id == run_id)
                .and_then(|run| run.workspace_path.as_deref())
                .map(PathBuf::from),
        }?;
        Some(root.join(&resource.relative_path))
    }
}

/// The zoom range and step of the viewer `path` opens in. A file no media
/// viewer takes is a rendered HTML page, which zooms as a web page does.
pub(super) fn media_zoom_policy(path: &str) -> editor_view::ZoomPolicy {
    match editor_view::media_viewer_for(path) {
        Some(editor_view::MediaViewer::Image) => editor_view::IMAGE_ZOOM,
        Some(editor_view::MediaViewer::Pdf) => editor_view::PDF_ZOOM,
        Some(editor_view::MediaViewer::Video | editor_view::MediaViewer::Audio) => {
            editor_view::VIDEO_ZOOM
        }
        None => crate::pane_zoom::PAGE_ZOOM,
    }
}

pub(super) fn fitted_image_box(
    natural: (u32, u32),
    viewport: (f32, f32),
    zoom: f32,
    rotation: u16,
) -> (f32, f32) {
    let (width, height) = if rotation.is_multiple_of(180) {
        natural
    } else {
        (natural.1, natural.0)
    };
    let width = (width as f32).max(1.0);
    let height = (height as f32).max(1.0);
    let fit = 1.0_f32
        .min((viewport.0 - 64.0).max(1.0) / width)
        .min((viewport.1 - 64.0).max(1.0) / height);
    (width * fit * zoom, height * fit * zoom)
}

pub(super) fn anchored_image_axis(
    viewport: f32,
    scroll: f32,
    anchor: f32,
    from: f32,
    to: f32,
) -> f32 {
    let offset = |length: f32| (viewport.max(length + 64.0) - length) / 2.0;
    let fraction = (scroll + anchor - offset(from)) / from.max(1.0);
    (offset(to) + fraction * to - anchor).clamp(0.0, (to + 64.0 - viewport).max(0.0))
}

#[cfg(test)]
mod viewport_tests {
    use super::*;

    #[test]
    fn image_layout_fits_without_upscaling_and_keeps_enlarged_edges_reachable() {
        assert_eq!(
            fitted_image_box((100, 50), (500.0, 400.0), 1.0, 0),
            (100.0, 50.0)
        );
        assert_eq!(
            fitted_image_box((1000, 500), (564.0, 464.0), 1.0, 0),
            (500.0, 250.0)
        );
        assert_eq!(
            fitted_image_box((1000, 500), (564.0, 464.0), 2.0, 90),
            (400.0, 800.0)
        );
    }

    #[test]
    fn zoom_keeps_the_image_point_under_each_anchor() {
        assert_eq!(anchored_image_axis(500.0, 0.0, 250.0, 400.0, 800.0), 182.0);
        assert_eq!(
            anchored_image_axis(500.0, 100.0, 100.0, 800.0, 1000.0),
            142.0
        );
        assert_eq!(anchored_image_axis(500.0, 0.0, 0.0, 400.0, 100.0), 0.0);
    }
}
