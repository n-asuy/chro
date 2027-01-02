use super::super::*;

impl ChroShell {
    pub(super) fn file_editor_find_bar(
        &self,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let find = self
            .file_editor_finds
            .get(resource)
            .filter(|find| find.open)?;
        let input = find.input.clone();
        let active = find
            .model
            .active_index()
            .map(|index| index + 1)
            .unwrap_or(0);
        let count = find.model.matches().len();
        let previous_resource = resource.clone();
        let next_resource = resource.clone();
        let close_resource = resource.clone();
        Some(
            div()
                .h(px(38.0))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(5.0))
                .px(px(12.0))
                .border_b_1()
                .border_color(p::card_border())
                .child(icon("search", 13.0, p::muted()))
                .child(div().w(px(220.0)).child(text_field(input, cx)))
                .child(
                    div()
                        .min_w(px(54.0))
                        .text_size(px(10.5))
                        .text_color(p::muted())
                        .child(format!("{active}/{count}")),
                )
                .child(
                    div()
                        .id("frontmatter-find-previous")
                        .size(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                            shell.step_file_editor_find(previous_resource.clone(), -1, cx)
                        }))
                        .child(icon("chevron-up", 13.0, p::muted())),
                )
                .child(
                    div()
                        .id("frontmatter-find-next")
                        .size(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                            shell.step_file_editor_find(next_resource.clone(), 1, cx)
                        }))
                        .child(icon("chevron-down", 13.0, p::muted())),
                )
                .child(
                    div()
                        .id("frontmatter-find-close")
                        .size(px(24.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(cx.listener(move |shell, _event, window, cx| {
                            shell.close_file_editor_find(close_resource.clone(), window, cx)
                        }))
                        .child(icon("x", 13.0, p::muted())),
                )
                .into_any_element(),
        )
    }

    pub(in crate::shell) fn ensure_open_file_images(&mut self, cx: &mut Context<Self>) {
        let resources = self
            .surface_tabs()
            .into_iter()
            .filter_map(|tab| {
                let TabKind::File { path, task_run_id } = &tab.kind else {
                    return None;
                };
                is_image_path(path)
                    .then(|| self.file_resource(path, *task_run_id))
                    .flatten()
            })
            .collect::<HashSet<_>>();
        self.file_image_states
            .retain(|resource, _| resources.contains(resource));
        for resource in resources {
            let Some(source) = self.file_binary_path(&resource) else {
                continue;
            };
            let signature = self.file_tree_signature(&resource, cx);
            if self
                .file_image_states
                .get(&resource)
                .is_some_and(|state| state.matches_source(&source, signature))
            {
                continue;
            }
            self.file_media_viewers.remove(&resource);
            self.file_image_states.insert(
                resource.clone(),
                FileImageState::Loading {
                    source: source.clone(),
                    signature,
                },
            );
            let read = self.host.asset(source.clone());
            cx.spawn(async move |shell, cx| {
                let result = match read.await {
                    Ok(response) if (200..300).contains(&response.status) => {
                        cx.background_executor()
                            .spawn(async move { crate::user_images::dimensions(&response.body) })
                            .await
                    }
                    Ok(response) => Err(format!("image HTTP status {}", response.status)),
                    Err(error) => Err(error.to_string()),
                };
                shell
                    .update(cx, |shell, cx| {
                        let still_current = shell
                            .file_image_states
                            .get(&resource)
                            .is_some_and(|state| state.matches_source(&source, signature));
                        if !still_current {
                            return;
                        }
                        let state = match result {
                            Ok(dimensions) => FileImageState::Ready {
                                source,
                                signature,
                                dimensions,
                            },
                            Err(error) => FileImageState::Failed {
                                source,
                                signature,
                                error,
                            },
                        };
                        let failed = match &state {
                            FileImageState::Failed { error, .. } => Some(error.clone()),
                            _ => None,
                        };
                        shell.file_image_states.insert(resource.clone(), state);
                        if let Some(error) = failed.filter(|_| shell.is_edge()) {
                            shell.edge_panel_file_failed(&resource, &error, cx);
                        }
                        cx.notify();
                    })
                    .ok();
            })
            .detach();
        }
    }

    /// The server-relative path of a workspace file's bytes.
    pub(in crate::shell) fn file_binary_path(&self, resource: &FileResourceKey) -> Option<String> {
        let scope = match resource.scope {
            backend_protocol::WorkspaceScope::Project(id) => {
                backend_protocol::GitScope::Project(id)
            }
            backend_protocol::WorkspaceScope::Run(id) => backend_protocol::GitScope::Run(id),
        };
        crate::services::backend::resource_path(|origin| {
            backend_protocol::client::scoped_binary_file_url(origin, scope, &resource.relative_path)
        })
    }

    /// What identifies the current content of a workspace file: its size and
    /// modification time in the loaded file tree, or 0 when the tree does
    /// not show it.
    fn file_tree_signature(&self, resource: &FileResourceKey, cx: &App) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        let Some(WorkspaceTreeState::Ready(tree)) =
            self.workspace_store.read(cx).trees().get(&resource.scope)
        else {
            return 0;
        };
        let Some(node) = tree.node(&resource.relative_path) else {
            return 0;
        };
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        (node.entry.size, node.entry.modified_at.as_deref()).hash(&mut hasher);
        hasher.finish()
    }

    pub(super) fn file_media_button(
        &self,
        id: &'static str,
        label: &'static str,
        resource: FileResourceKey,
        action: FileMediaAction,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element_id = SharedString::from(format!(
            "{id}-{}",
            stable_text_hash(&resource.relative_path)
        ));
        div()
            .id(element_id)
            .h(px(26.0))
            .min_w(px(26.0))
            .px(px(7.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .text_size(px(10.5))
            .text_color(if disabled { p::chevron() } else { p::muted() })
            .when(!disabled, |button| {
                button
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                        shell.apply_file_media_action(resource.clone(), action, cx)
                    }))
            })
            .child(label)
            .into_any_element()
    }

    pub(super) fn file_excalidraw_content(&self, resource: &FileResourceKey) -> Option<AnyElement> {
        let session = self.file_excalidraw_sessions.get(resource)?;
        let native_view = session.native_view.clone();
        // The canvas stays blank while the drawing's images are read.
        let Some(initial_document) = session.initial_document.clone() else {
            return Some(div().size_full().bg(gpui::rgb(0xffffff)).into_any_element());
        };
        let language = self.locale().language_tag();
        Some(
            div()
                .relative()
                .size_full()
                .bg(gpui::rgb(0xffffff))
                .child(div().absolute().inset_0().child(
                    native_view.clone().with_role("file-surface").element(
                        ui_core::host::SurfaceSpec {
                            kind: ui_core::host::SurfaceKind::Excalidraw,
                            resource: initial_document.clone(),
                            init_script: Some(format!(
                                "window.chroSetLanguage && window.chroSetLanguage({});",
                                serde_json::to_string(language).expect("language is serializable")
                            )),
                            scale: 1.0,
                            rotation_degrees: 0,
                        },
                        self.host.clone(),
                        self.surface_mount.clone(),
                    ),
                ))
                .into_any_element(),
        )
    }

    pub(super) fn file_codemirror_content(
        &self,
        resource: &FileResourceKey,
        path: &str,
        kind: editor_view::DocumentKind,
        file_size_bytes: Option<u64>,
        cx: &App,
    ) -> Option<AnyElement> {
        if self.e2e_native_editor_fallback {
            return None;
        }
        if is_markdown_path(path) {
            return None;
        }
        let session = self.file_codemirror_sessions.get(resource)?;
        let editor_config = self
            .settings
            .read(cx)
            .editor()
            .current()
            .cloned()
            .unwrap_or_default();
        let binary_url = self
            .backend_ready()
            .then(|| {
                let scope = match resource.scope {
                    backend_protocol::WorkspaceScope::Project(project_id) => {
                        backend_protocol::GitScope::Project(project_id)
                    }
                    backend_protocol::WorkspaceScope::Run(run_id) => {
                        backend_protocol::GitScope::Run(run_id)
                    }
                };
                crate::services::backend::resource_path(|origin| {
                    backend_protocol::client::scoped_binary_file_url(
                        origin,
                        scope,
                        &resource.relative_path,
                    )
                })
            })
            .flatten();
        let code_view = editor_view::resolve_code_view_state(editor_view::CodeViewInput {
            file_size_bytes,
            is_html: kind == editor_view::DocumentKind::Html,
            html_view_mode: editor_view::HtmlViewMode::Raw,
            fullscreen_requested: false,
        });
        let prose = kind == editor_view::DocumentKind::Prose && !code_view.large_text_safe_mode;
        let file_extension = if code_view.syntax_highlighting {
            path.rsplit_once('.')
                .map(|(_, extension)| extension.to_ascii_lowercase())
        } else {
            None
        };
        let target = self.served_editor_asset_target(resource);
        let config = serde_json::to_string(&serde_json::json!({
            "content": session.initial_content.as_str(),
            "filePath": resource.relative_path.as_str(),
            "fileExtension": file_extension,
            "csv": if let editor_view::DocumentKind::Csv { delimiter } = kind {
                Some(serde_json::json!({ "delimiter": delimiter.to_string(), "labels": {
                    "addRow": self.text(T::FileCsvAddRow), "addColumn": self.text(T::FileCsvAddColumn),
                    "deleteRow": self.text(T::FileCsvDeleteRow), "deleteColumn": self.text(T::FileCsvDeleteColumn),
                    "rowCountLabel": self.text(T::FileCsvRows), "columnCountLabel": self.text(T::FileCsvColumns),
                }}))
            } else { None },
            "mode": if prose { "prose" } else { "code" },
            "lineWrapping": editor_config.line_wrapping && code_view.line_wrapping,
            "readOnly": !resource.is_writable(),
            "dark": p::is_dark(),
            "binaryUrl": binary_url,
            "documentUrl": target,
            "workspaceRoot": resource.workspace_root,

            "fontSize": editor_config.font_size,
            "fontFamily": editor_config.font_family.as_deref(),
            "lineHeight": editor_config.line_height,
            "showLineNumbers": editor_config.show_line_numbers,
            "tabSize": editor_config.tab_size,
            "indentWithSpaces": editor_config.indent_with_spaces,
        }))
        .ok()?;
        let native_view = session.native_view.clone();
        Some(
            div()
                .relative()
                .w_full()
                .min_w_0()
                .flex_1()
                .min_h_0()
                .bg(if p::is_dark() {
                    gpui::rgb(0x1e1e1e)
                } else {
                    gpui::rgb(0xffffff)
                })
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
                ))
                .into_any_element(),
        )
    }

    pub(in crate::shell) fn file_content(
        &self,
        tab_id: TabId,
        path: &str,
        task_run_id: Option<backend_protocol::RunId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        crate::shell::regions::probe_region(
            "file-editor",
            self.file_content_with_options(
                tab_id,
                path,
                task_run_id,
                super::FileViewOptions::default(),
                cx,
            ),
        )
    }

    pub(in crate::shell) fn file_content_with_options(
        &self,
        tab_id: TabId,
        path: &str,
        task_run_id: Option<backend_protocol::RunId>,
        options: super::FileViewOptions,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(resource) = self.file_resource(path, task_run_id) else {
            return self.resource_empty_state(
                self.text(T::FileViewFile),
                path,
                self.ui_label(
                    "The file is not bound to an active workspace.",
                    "このファイルは開いているワークスペースに属していません。",
                ),
            );
        };
        let header = |detail: String| {
            div()
                .h(px(38.0))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(12.0))
                .border_b_1()
                .border_color(p::card_border())
                .child(icon("file-text", 14.0, p::muted()))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(11.5))
                        .children(options.show_path_bar.then(|| path.to_string())),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(p::muted())
                        .child(detail),
                )
        };

        if editor_view::is_xlsx_path(path) {
            return self.workbook_content(&resource, cx);
        }
        if is_image_path(path) {
            let git_scope = match resource.scope {
                backend_protocol::WorkspaceScope::Project(project_id) => {
                    backend_protocol::GitScope::Project(project_id)
                }
                backend_protocol::WorkspaceScope::Run(run_id) => {
                    backend_protocol::GitScope::Run(run_id)
                }
            };
            let _ = git_scope;
            let url = self.file_binary_path(&resource);
            let transform = self
                .file_media_viewers
                .get(&resource)
                .copied()
                .unwrap_or_default();
            let image_state = self.file_image_states.get(&resource).cloned();
            let decoded_image = match &image_state {
                Some(FileImageState::Ready {
                    source, signature, ..
                }) => Some(format!("{source}&_r={signature}")),
                _ => None,
            };
            let dimensions = match &image_state {
                Some(FileImageState::Ready { dimensions, .. }) => Some(*dimensions),
                _ => None,
            };
            let image_revision = match &image_state {
                Some(FileImageState::Ready { signature, .. }) => *signature,
                _ => 0,
            };
            let decode_error = match &image_state {
                Some(FileImageState::Failed { error, .. }) => Some(error.clone()),
                _ => None,
            };
            let fallback_url = decoded_image
                .is_none()
                .then_some(url)
                .flatten()
                .map(|url| format!("{url}&_r={}", self.file_tree_signature(&resource, cx)));
            let missing_image = decoded_image.is_none() && fallback_url.is_none();
            let zoom_out_resource = resource.clone();
            let zoom_in_resource = resource.clone();
            let rotate_resource = resource.clone();
            let reset_resource = resource.clone();
            let image_scroll = self
                .file_views
                .image_scrolls
                .borrow_mut()
                .entry(resource.clone())
                .or_default()
                .clone();
            let viewer_scroll_id = SharedString::from(format!(
                "image-viewer-scroll-{}",
                stable_text_hash(&resource.relative_path)
            ));
            return div()
                .size_full()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .h(px(48.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .px(px(14.0))
                        .border_b_1()
                        .border_color(p::card_border())
                        .child(icon("image", 14.0, p::muted()))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(11.5))
                                .children(options.show_path_bar.then(|| path.to_string())),
                        )
                        .child(self.file_media_button(
                            "image-zoom-out",
                            "−",
                            zoom_out_resource,
                            FileMediaAction::ZoomOut,
                            transform.scale <= editor_view::IMAGE_ZOOM.min,
                            cx,
                        ))
                        .child(
                            div()
                                .w(px(48.0))
                                .text_center()
                                .text_size(px(10.5))
                                .text_color(p::muted())
                                .child(format!("{}%", (transform.scale * 100.0).round())),
                        )
                        .child(self.file_media_button(
                            "image-zoom-in",
                            "+",
                            zoom_in_resource,
                            FileMediaAction::ZoomIn,
                            transform.scale >= editor_view::IMAGE_ZOOM.max,
                            cx,
                        ))
                        .child(self.file_media_button(
                            "image-rotate",
                            self.ui_label("Rotate", "回転"),
                            rotate_resource,
                            FileMediaAction::Rotate,
                            false,
                            cx,
                        ))
                        .child(
                            self.file_media_button(
                                "image-reset",
                                self.locale()
                                    .text(ui_core::i18n::MessageKey::MediaViewerReset),
                                reset_resource,
                                FileMediaAction::Reset,
                                transform == editor_view::MediaViewerTransform::default(),
                                cx,
                            ),
                        ),
                )
                .child(
                    div()
                        .id(viewer_scroll_id)
                        .flex_1()
                        .min_h_0()
                        .track_scroll(&image_scroll)
                        .horizontal_scroll()
                        .overflow_y_scroll()
                        .bg(p::hover())
                        .child({
                            let shell = cx.weak_entity();
                            let resource = resource.clone();
                            super::super::zoom::zoom_gesture(
                                image_scroll.clone(),
                                move |factor, position, cx| {
                                    let _ = shell.update(cx, |shell, cx| {
                                        shell.zoom_file_image_at(
                                            resource.clone(),
                                            factor,
                                            position,
                                            cx,
                                        );
                                    });
                                },
                            )
                        })
                        .when_some(decoded_image, |body, image| {
                            if let Some(dimensions) = dimensions {
                                body.child(FittedImage {
                                    handle: image_scroll.clone(),
                                    dimensions,
                                    transform,
                                    image,
                                    revision: image_revision,
                                })
                            } else {
                                body
                            }
                        })
                        .when_some(fallback_url, |body, url| {
                            let loading = self.ui_label("Loading image…", "画像を読み込み中…");
                            let failed = self
                                .ui_label("Failed to load image.", "画像を読み込めませんでした。");
                            body.child(
                                crate::user_images::backend_img(url)
                                    .w(relative(transform.scale))
                                    .h(relative(transform.scale))
                                    .object_fit(ObjectFit::Contain)
                                    .with_loading(move || {
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .text_size(px(11.0))
                                            .text_color(p::muted())
                                            .child(crate::icons::spinner(13.0, p::muted()))
                                            .child(loading)
                                            .into_any_element()
                                    })
                                    .with_fallback(move || {
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(p::error_text())
                                            .child(failed)
                                            .into_any_element()
                                    }),
                            )
                        })
                        .when(missing_image, |body| {
                            body.text_size(px(11.5)).text_color(p::muted()).child(
                                self.ui_label("Unable to load image.", "画像を読み込めません。"),
                            )
                        }),
                )
                .child(
                    div()
                        .h(px(30.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .px(px(14.0))
                        .border_t_1()
                        .border_color(p::card_border())
                        .text_size(px(10.0))
                        .text_color(p::muted())
                        .children(options.show_path_bar.then(|| path.to_string()))
                        .when_some(dimensions, |footer, (width, height)| {
                            footer.child(format!("{width} × {height} px"))
                        })
                        .child(format!("{}°", transform.rotation_degrees))
                        .when_some(decode_error, |footer, error| {
                            footer.child(div().truncate().text_color(p::warning()).child(
                                if self.locale() == Locale::Ja {
                                    format!("画像を変換できません（{error}）")
                                } else {
                                    format!("Native transform unavailable: {error}")
                                },
                            ))
                        }),
                )
                .into_any_element();
        }

        if is_audio_path(path) {
            let target = self.served_asset_target(&resource, cx);
            let native_view = self.file_view_slot(&resource);
            let body = if let Some(url) = target {
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .bg(p::hover())
                    .child(div().absolute().inset_0().child(
                        native_view.clone().with_role("file-surface").element(
                            ui_core::host::SurfaceSpec {
                                kind: ui_core::host::SurfaceKind::Audio,
                                resource: url.clone(),
                                init_script: None,
                                scale: 1.0,
                                rotation_degrees: 0,
                            },
                            self.host.clone(),
                            self.surface_mount.clone(),
                        ),
                    ))
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .text_color(p::error_text())
                    .child(self.ui_label(
                        "Unable to prepare Audio preview.",
                        "音声のプレビューを準備できませんでした。",
                    ))
                    .into_any_element()
            };
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(48.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .px(px(14.0))
                        .border_b_1()
                        .border_color(p::card_border())
                        .child(icon("audio-lines", 14.0, p::muted()))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(11.5))
                                .children(options.show_path_bar.then(|| path.to_string())),
                        ),
                )
                .child(body)
                .into_any_element();
        }

        if is_pdf_path(path) || is_video_path(path) {
            let is_pdf = is_pdf_path(path);
            let zoom_policy = super::super::file_render_support::media_zoom_policy(path);
            let kind = if is_pdf {
                "PDF"
            } else {
                self.ui_label("Video", "動画")
            };
            let native_kind = if is_pdf {
                ui_core::host::SurfaceKind::Pdf
            } else {
                ui_core::host::SurfaceKind::Video
            };
            let transform = self
                .file_media_viewers
                .get(&resource)
                .copied()
                .unwrap_or_default();
            let target = self.served_asset_target(&resource, cx);
            let native_view = self.file_view_slot(&resource);
            let zoom_out_resource = resource.clone();
            let zoom_in_resource = resource.clone();
            let rotate_resource = resource.clone();
            let reset_resource = resource.clone();
            let body = if let Some(url) = target {
                let native_view = native_view.clone();
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .bg(p::hover())
                    .child(div().absolute().inset_0().child(
                        native_view.clone().with_role("file-surface").element(
                            ui_core::host::SurfaceSpec {
                                kind: native_kind,
                                resource: url.clone(),
                                init_script: None,
                                scale: transform.scale,
                                rotation_degrees: transform.rotation_degrees,
                            },
                            self.host.clone(),
                            self.surface_mount.clone(),
                        ),
                    ))
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.5))
                    .text_color(p::error_text())
                    .child(if self.locale() == Locale::Ja {
                        format!("{kind} のプレビューを準備できませんでした。")
                    } else {
                        format!("Unable to prepare {kind} preview.")
                    })
                    .into_any_element()
            };
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(px(48.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .px(px(14.0))
                        .border_b_1()
                        .border_color(p::card_border())
                        .child(icon(
                            if is_pdf { "file-text" } else { "laptop" },
                            14.0,
                            p::muted(),
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(11.5))
                                .children(options.show_path_bar.then(|| path.to_string())),
                        )
                        .children(self.file_views.media_metadata.get(&resource).cloned().map(
                            |label| {
                                div()
                                    .text_size(px(10.5))
                                    .text_color(p::muted())
                                    .child(label)
                            },
                        ))
                        .child(self.file_media_button(
                            "native-media-zoom-out",
                            "−",
                            zoom_out_resource,
                            FileMediaAction::ZoomOut,
                            transform.scale <= zoom_policy.min,
                            cx,
                        ))
                        .child(
                            div()
                                .w(px(48.0))
                                .text_center()
                                .text_size(px(10.5))
                                .text_color(p::muted())
                                .child(format!("{}%", (transform.scale * 100.0).round())),
                        )
                        .child(self.file_media_button(
                            "native-media-zoom-in",
                            "+",
                            zoom_in_resource,
                            FileMediaAction::ZoomIn,
                            transform.scale >= zoom_policy.max,
                            cx,
                        ))
                        .child(self.file_media_button(
                            "native-media-rotate",
                            self.ui_label("Rotate", "回転"),
                            rotate_resource,
                            FileMediaAction::Rotate,
                            false,
                            cx,
                        ))
                        .child(
                            self.file_media_button(
                                "native-media-reset",
                                self.locale()
                                    .text(ui_core::i18n::MessageKey::MediaViewerReset),
                                reset_resource,
                                FileMediaAction::Reset,
                                transform == editor_view::MediaViewerTransform::default(),
                                cx,
                            ),
                        ),
                )
                .child(body)
                .child(
                    div()
                        .h(px(30.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .px(px(14.0))
                        .border_t_1()
                        .border_color(p::card_border())
                        .text_size(px(10.0))
                        .text_color(p::muted())
                        .children(options.show_path_bar.then(|| path.to_string()))
                        .child(kind)
                        .children(
                            self.file_views
                                .media_metadata
                                .get(&resource)
                                .cloned()
                                .map(|label| div().child(label)),
                        )
                        .child(format!("{}°", transform.rotation_degrees)),
                )
                .into_any_element();
        }

        let state = self
            .documents
            .read(cx)
            .get(&resource)
            .cloned()
            .unwrap_or(FileDocumentState::Loading);
        match state {
            FileDocumentState::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(7.0))
                .text_size(px(11.5))
                .text_color(p::muted())
                .child(crate::icons::spinner(14.0, p::muted()))
                .child(self.ui_label("Loading file…", "ファイルを読み込み中…"))
                .into_any_element(),
            FileDocumentState::Failed(error) => {
                let friendly = file_error_message_key(&error);
                let retry = resource.clone();
                let reveal = resource.clone();
                let external = resource.clone();
                let copy_path = self
                    .local_file_resource_path(&resource, cx)
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|| resource.relative_path.clone());
                let unsupported = file_error_is_unsupported_binary(&error);
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.0))
                    .px(px(20.0))
                    .text_size(px(11.5))
                    .text_color(p::muted())
                    .child(if let Some(key) = friendly {
                        self.text(key)
                    } else if unsupported {
                        self.ui_label(
                            "Unsupported or binary file",
                            "未対応の形式またはバイナリファイルです",
                        )
                    } else {
                        self.ui_label("Unable to open file", "ファイルを開けません")
                    })
                    .when(friendly.is_none(), |view| {
                        view.child(div().text_size(px(10.5)).child(error))
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(!unsupported, |actions| {
                                actions.child(
                                    div()
                                        .id("file-document-retry")
                                        .rounded(px(5.0))
                                        .border_1()
                                        .border_color(p::card_border())
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(p::hover()))
                                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                                            shell.api.request_file_document(retry.clone(), true);
                                            cx.notify();
                                        }))
                                        .child(self.text(T::UploadsRetryButton)),
                                )
                            })
                            .child(
                                div()
                                    .id("file-document-open-externally")
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(p::hover()))
                                    .on_click(cx.listener(move |shell, _event, _window, cx| {
                                        shell.open_file_externally(external.clone(), cx);
                                    }))
                                    .child(self.ui_label("Open externally", "外部アプリで開く")),
                            )
                            .child(
                                div()
                                    .id("file-document-reveal")
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(p::hover()))
                                    .on_click(cx.listener(move |shell, _event, _window, _cx| {
                                        shell.api.request_workspace_file_operation(
                                            WorkspaceFileOperation::Reveal {
                                                scope: reveal.scope,
                                                relative_path: reveal.relative_path.clone(),
                                            },
                                        );
                                    }))
                                    .child(self.text(T::RevealInFinder)),
                            )
                            .child(
                                div()
                                    .id("file-document-copy-path")
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(p::hover()))
                                    .on_click(move |_event, _window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_path.clone(),
                                        ));
                                    })
                                    .child(self.ui_label("Copy Path", "パスをコピー")),
                            ),
                    )
                    .into_any_element()
            }
            FileDocumentState::Ready(file) => {
                let detail = if file.truncated {
                    if self.locale() == Locale::Ja {
                        format!("{} · 一部のみ表示", format_file_size(file.size))
                    } else {
                        format!("{} · truncated", format_file_size(file.size))
                    }
                } else {
                    format_file_size(file.size)
                };
                let panel_source = self.is_edge()
                    && self.session_cards.side_panel.rendered_mode
                        == Some(crate::open_target::FileViewMode::Source);
                let document_kind = if panel_source && !is_markdown_path(path) {
                    editor_view::DocumentKind::Text
                } else {
                    editor_view::detect_document_kind(path, false)
                };
                if self.file_changes_shown(&resource) {
                    if let Some(view) = self.file_changes_content(path, &resource, cx) {
                        return view;
                    }
                }
                let opens_viewer =
                    |viewer| editor_view::opens_in_structured_viewer(viewer, Some(file.size));
                if document_kind == editor_view::DocumentKind::Cbase
                    && opens_viewer(editor_view::StructuredViewer::Base)
                {
                    if let Some(view) = self.cbase_file_content(path, &detail, &resource, cx) {
                        return view;
                    }
                }
                if matches!(document_kind, editor_view::DocumentKind::Csv { .. })
                    && opens_viewer(editor_view::StructuredViewer::Spreadsheet)
                {
                    if let Some(view) = self.file_csv_editor_content(path, &detail, &resource, cx) {
                        return view;
                    }
                }
                if document_kind == editor_view::DocumentKind::Excalidraw {
                    if let Some(view) = self.file_excalidraw_content(&resource) {
                        return view;
                    }
                }
                if is_markdown_path(path) {
                    if let Some(view) =
                        self.file_frontmatter_editor_content(path, &detail, &resource, cx)
                    {
                        return view;
                    }
                }
                if is_markdown_path(path) {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(editor) = self.native_markdown_content(&resource, cx) {
                        return div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .bg(gpui::rgb(super::markdown_background(p::is_dark())))
                            .children(self.file_editor_find_bar(&resource, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .max_w(px(800.0))
                                    .mx_auto()
                                    .px(px(super::MARKDOWN_PADDING_X))
                                    .py(px(super::MARKDOWN_PADDING_Y))
                                    .child(editor),
                            )
                            .into_any_element();
                    }
                }
                let editor_session = self.file_editor_sessions.get(&resource);
                if editor_view::renders_editor_surface(document_kind, editor_session.is_some()) {
                    let input = editor_session.map(|session| session.input.clone());
                    let (dirty, saving, save_error) =
                        editor_session.map_or((false, false, None), |session| {
                            let document = session.doc();
                            (
                                document.buffer.is_dirty(),
                                document.is_writing(),
                                document.last_error().map(str::to_string),
                            )
                        });
                    let can_preview = document_kind == editor_view::DocumentKind::Html;
                    let preview_requested =
                        can_preview && self.file_editor_preview.contains(&resource);
                    let code_view =
                        editor_view::resolve_code_view_state(editor_view::CodeViewInput {
                            file_size_bytes: Some(file.size),
                            is_html: can_preview,
                            html_view_mode: if preview_requested {
                                editor_view::HtmlViewMode::Preview
                            } else {
                                editor_view::HtmlViewMode::Raw
                            },
                            fullscreen_requested: false,
                        });
                    let previewing = code_view.show_html_preview;
                    let prose_editing = document_kind == editor_view::DocumentKind::Prose
                        && !code_view.large_text_safe_mode;
                    let html_previewing = previewing;
                    let offline_html = self
                        .is_edge()
                        .then(|| format!("chro-offline-html:{}", file.content));
                    let refresh_resource = resource.clone();
                    let preview_resource = resource.clone();
                    let raw_resource = resource.clone();
                    let save_resource = resource.clone();
                    let find_previous_resource = resource.clone();
                    let find_next_resource = resource.clone();
                    let find_close_resource = resource.clone();
                    let find_bar = self
                        .file_editor_finds
                        .get(&resource)
                        .filter(|find| find.open)
                        .map(|find| {
                            (
                                find.input.clone(),
                                find.model
                                    .active_index()
                                    .map(|index| index + 1)
                                    .unwrap_or(0),
                                find.model.matches().len(),
                            )
                        });
                    let file_name = path.rsplit('/').next().unwrap_or(path).to_string();
                    let header_path = parent_relative_path(path).to_string();
                    // While the fullscreen overlay is up it owns the one native
                    // view for this resource. The pane behind it must not also
                    // mount that same view: two canvases driving one webview to
                    // different bounds every paint thrash its frame (a visible
                    // flicker) and fight over OS focus (the composer stops
                    // accepting input).
                    let html_preview = html_previewing
                        .then(|| {
                            let url = self.served_asset_target(&resource, cx)?;
                            let scale = self
                                .file_media_viewers
                                .get(&resource)
                                .map_or(1.0, |transform| transform.scale);
                            Some((self.file_view_slot(&resource), url, scale))
                        })
                        .flatten();
                    // Beside the frame rather than over it, so it never hides the
                    // element being commented on.
                    let annotation_tray = html_previewing
                        .then(|| self.preview_annotation_tray(&resource, cx))
                        .flatten();
                    let codemirror = (!previewing)
                        .then(|| {
                            self.file_codemirror_content(
                                &resource,
                                path,
                                document_kind,
                                Some(file.size),
                                cx,
                            )
                        })
                        .flatten();
                    let native_editor_available = codemirror.is_some();
                    return div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .children(options.show_path_bar.then(||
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
                                        .child(header_path),
                                )
                                .children(self.file_changes_toggle(&resource, cx))
                                .when(code_view.show_html_toolbar, |bar| {
                                    bar.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .when(previewing, |controls| {
                                                controls
                                                    .child(self.preview_annotate_toggle(&resource, cx))
                                                    .child(
                                                        div()
                                                            .id("html-preview-refresh")
                                                            .size(px(24.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .rounded(px(4.0))
                                                            .cursor_pointer()
                                                            .hover(|style| style.bg(p::card_bg()))
                                                            .on_click(cx.listener(
                                                                move |shell, _event, _window, cx| {
                                                                    shell.refresh_html_preview(
                                                                        refresh_resource.clone(),
                                                                        cx,
                                                                    )
                                                                },
                                                            ))
                                                            .child(icon(
                                                                "refresh-cw",
                                                                13.5,
                                                                p::muted(),
                                                            )),
                                                    )
                                            })
                                            .child(
                                                div()
                                                    .id("html-preview-mode")
                                                    .h(px(24.0))
                                                    .px(px(8.0))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .rounded(px(4.0))
                                                    .cursor_pointer()
                                                    .text_size(px(11.0))
                                                    .text_color(p::muted())
                                                    .when(previewing, |button| {
                                                        button.bg(p::card_bg()).text_color(p::text())
                                                    })
                                                    .hover(|style| style.bg(p::card_bg()))
                                                    .on_click(cx.listener(
                                                        move |shell, _event, _window, cx| {
                                                            shell.set_html_preview_mode(
                                                                preview_resource.clone(),
                                                                true,
                                                                cx,
                                                            )
                                                        },
                                                    ))
                                                    .child(icon("eye", 13.5, p::muted()))
                                                    .child(self.text(T::FilePreviewTitle)),
                                            )
                                            .child(
                                                div()
                                                    .id("html-raw-mode")
                                                    .h(px(24.0))
                                                    .px(px(8.0))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .rounded(px(4.0))
                                                    .cursor_pointer()
                                                    .text_size(px(11.0))
                                                    .text_color(p::muted())
                                                    .when(!previewing, |button| {
                                                        button.bg(p::card_bg()).text_color(p::text())
                                                    })
                                                    .hover(|style| style.bg(p::card_bg()))
                                                    .on_click(cx.listener(
                                                        move |shell, _event, _window, cx| {
                                                            shell.set_html_preview_mode(
                                                                raw_resource.clone(),
                                                                false,
                                                                cx,
                                                            )
                                                        },
                                                    ))
                                                    .child(icon("code", 13.5, p::muted()))
                                                    .child(self.text(T::RawLabel)),
                                            ),
                                    )
                                })
                                .when(!can_preview && dirty && !saving, |bar| {
                                    bar.child(
                                        div()
                                            .id("file-editor-save-now")
                                            .rounded(px(5.0))
                                            .px(px(7.0))
                                            .py(px(4.0))
                                            .cursor_pointer()
                                            .text_size(px(10.5))
                                            .text_color(p::blue())
                                            .hover(|style| style.bg(p::hover()))
                                            .on_click(cx.listener(move |shell, _event, _window, cx| {
                                                shell.save_file_editor_now(save_resource.clone(), cx)
                                            }))
                                            .child(self.text(T::SaveButton)),
                                    )
                                }),
                        ))
                        .when(code_view.show_safe_mode_notice, |view| {
                            view.child(large_text_safe_mode_banner(
                                self.locale(),
                                file.size,
                                document_kind == editor_view::DocumentKind::Prose,
                            ))
                        })
                        .when_some(find_bar, |view, (input, active, count)| {
                            view.child(
                                div()
                                    .h(px(38.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .px(px(12.0))
                                    .border_b_1()
                                    .border_color(p::card_border())
                                    .child(icon("search", 13.0, p::muted()))
                                    .child(div().w(px(220.0)).child(text_field(input, cx)))
                                    .child(
                                        div()
                                            .min_w(px(54.0))
                                            .text_size(px(10.5))
                                            .text_color(p::muted())
                                            .child(format!("{active}/{count}")),
                                    )
                                    .child(
                                        div()
                                            .id("file-find-previous")
                                            .size(px(24.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.0))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(p::hover()))
                                            .on_click(cx.listener(
                                                move |shell, _event, _window, cx| {
                                                    shell.step_file_editor_find(
                                                        find_previous_resource.clone(),
                                                        -1,
                                                        cx,
                                                    )
                                                },
                                            ))
                                            .child(icon("chevron-up", 13.0, p::muted())),
                                    )
                                    .child(
                                        div()
                                            .id("file-find-next")
                                            .size(px(24.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.0))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(p::hover()))
                                            .on_click(cx.listener(
                                                move |shell, _event, _window, cx| {
                                                    shell.step_file_editor_find(
                                                        find_next_resource.clone(),
                                                        1,
                                                        cx,
                                                    )
                                                },
                                            ))
                                            .child(icon("chevron-down", 13.0, p::muted())),
                                    )
                                    .child(
                                        div()
                                            .id("file-find-close")
                                            .size(px(24.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.0))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(p::hover()))
                                            .on_click(cx.listener(
                                                move |shell, _event, window, cx| {
                                                    shell.close_file_editor_find(
                                                        find_close_resource.clone(),
                                                        window,
                                                        cx,
                                                    )
                                                },
                                            ))
                                            .child(icon("x", 13.0, p::muted())),
                                    ),
                                )
                            })
                        .when(prose_editing && !previewing, |view| {
                            view.child(
                                div()
                                    .h(px(32.0))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .px(px(12.0))
                                    .border_b_1()
                                    .border_color(p::card_border())
                                    .children([
                                        self.file_editor_format_button(
                                            "file-format-bold",
                                            "B",
                                            resource.clone(),
                                            editor_view::MarkdownCommand::Bold,
                                            cx,
                                        ),
                                        self.file_editor_format_button(
                                            "file-format-italic",
                                            "I",
                                            resource.clone(),
                                            editor_view::MarkdownCommand::Italic,
                                            cx,
                                        ),
                                        self.file_editor_format_button(
                                            "file-format-highlight",
                                            "==",
                                            resource.clone(),
                                            editor_view::MarkdownCommand::Highlight,
                                            cx,
                                        ),
                                        self.file_editor_format_button(
                                            "file-format-code",
                                            "</>",
                                            resource.clone(),
                                            editor_view::MarkdownCommand::InlineCode,
                                            cx,
                                        ),
                                        self.file_editor_format_button(
                                            "file-format-link",
                                            self.ui_label("Link", "リンク"),
                                            resource.clone(),
                                            editor_view::MarkdownCommand::Link,
                                            cx,
                                        ),
                                        self.file_editor_format_button(
                                            "file-format-bullet",
                                            self.ui_label("• List", "• リスト"),
                                            resource.clone(),
                                            editor_view::MarkdownCommand::BulletList,
                                            cx,
                                        ),
                                        self.file_editor_format_button(
                                            "file-format-task",
                                            self.ui_label("☐ Task", "☐ タスク"),
                                            resource.clone(),
                                            editor_view::MarkdownCommand::TaskList,
                                            cx,
                                        ),
                                        self.file_editor_format_button(
                                            "file-format-quote",
                                            self.ui_label("Quote", "引用"),
                                            resource.clone(),
                                            editor_view::MarkdownCommand::Quote,
                                            cx,
                                        ),
                                    ]),
                            )
                        })
                        .when_some(save_error, |view, error| {
                            view.child(
                                div()
                                    .mx(px(12.0))
                                    .mt(px(8.0))
                                    .p(px(8.0))
                                    .rounded(px(6.0))
                                    .bg(p::error_bg())
                                    .text_size(px(11.0))
                                    .text_color(p::error_text())
                                    .child(save_failure_message(self.locale(), &error)),
                            )
                        })
                        .when_some(html_preview, |view, (native_view, url, scale)| {
                            view.child(
                                div()
                                    .flex_1()
                                    .min_h_0()
                                    .flex()
                                    .child(
                                div()
                                    .relative()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .bg(gpui::rgb(0xffffff))
                                    .child(
                                        div().absolute().inset_0().child(native_view.clone().with_role("file-surface").element(ui_core::host::SurfaceSpec { kind: ui_core::host::SurfaceKind::Html, resource: (offline_html.as_deref().unwrap_or(&url)).to_string(), init_script: None, scale, rotation_degrees: 0 }, self.host.clone(), self.surface_mount.clone())),
                                    ),
                                    )
                                    .children(annotation_tray),
                            )
                        })
                        .when_some(codemirror, |view, editor| view.child(editor))
                        .when_some(
                            input.filter(|_| !previewing && !native_editor_available),
                            |view, input| {
                                let scroll = self.file_views.code_scrolls.borrow_mut().entry(resource.clone()).or_default().clone();
                                view.child(div().relative().flex_1().min_h_0().flex().flex_col()
                                    .child(div().id("file-editor-scroll").flex_1().min_h_0().overflow_y_scroll().track_scroll(&scroll)
                                        .when(prose_editing, |editor| editor.px(px(50.0)).py(px(32.0)).font_family(p::FONT))
                                        .when(!prose_editing, |editor| editor.px(px(18.0)).py(px(14.0)).font_family(p::MONO_FONT))
                                        .child(div().w_full().when(prose_editing, |column| column.max_w(px(800.0)).mx_auto()).child(input)))
                                    .child(super::super::render::scroll_handle_scrollbar("file-input-scrollbar", scroll)))
                            },
                        )
                        .into_any_element();
                }
                if is_markdown_path(path) && !editor_view::is_large_text_safe_mode(Some(file.size))
                {
                    // A file with no edit session is read, not edited, so it
                    // reads through the same surface a message does instead of
                    // the editor's line renderer.
                    return div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .children(options.show_path_bar.then(|| header(detail)))
                        .when(file.truncated, |view| {
                            view.child(file_truncated_banner(self.text(T::FileTruncatedPreview)))
                        })
                        .child(
                            self.standalone_markdown_surface(
                                tab_id,
                                "markdown-file-scroll",
                                &file.content,
                                self.file_views
                                    .code_scrolls
                                    .borrow_mut()
                                    .entry(resource.clone())
                                    .or_default()
                                    .clone(),
                                cx,
                            ),
                        )
                        .into_any_element();
                }
                if let Some(editor) = self.file_codemirror_content(
                    &resource,
                    path,
                    document_kind,
                    Some(file.size),
                    cx,
                ) {
                    return div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .children(options.show_path_bar.then(|| header(detail)))
                        .when(file.truncated, |view| {
                            view.child(file_truncated_banner(self.text(T::FileTruncatedPreview)))
                        })
                        .child(editor)
                        .into_any_element();
                }
                let lines = Arc::new(
                    file.content
                        .split('\n')
                        .map(|line| line.strip_suffix('\r').unwrap_or(line).to_string())
                        .collect::<Vec<_>>(),
                );
                let state = self.file_document_list_state(&resource, lines.len());
                let reveal_line = self.file_reveal_lines.borrow().get(&resource).copied();
                if let Some(line) = reveal_line {
                    if super::super::render::center_list_row(
                        &state,
                        line.saturating_sub(1).min(lines.len().saturating_sub(1)),
                        20.0,
                    ) {
                        self.file_reveal_lines.borrow_mut().remove(&resource);
                    } else {
                        cx.notify();
                    }
                }
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .children(options.show_path_bar.then(|| header(detail)))
                    .when(file.truncated, |view| {
                        view.child(file_truncated_banner(self.text(T::FileTruncatedPreview)))
                    })
                    .child(CodeLineViewport {
                        lines,
                        hash: stable_text_hash(&file.content),
                        state,
                        scroll: self
                            .file_views
                            .code_scrolls
                            .borrow_mut()
                            .entry(resource.clone())
                            .or_default()
                            .clone(),
                        scrollbar: !editor_view::is_large_text_safe_mode(Some(file.size)),
                    })
                    .into_any_element()
            }
        }
    }
}

#[derive(IntoElement)]
struct FittedImage {
    handle: ScrollHandle,
    dimensions: (u32, u32),
    transform: editor_view::MediaViewerTransform,
    /// The server-relative path of the image's bytes.
    image: String,
    revision: u64,
}

impl RenderOnce for FittedImage {
    fn render(self, window: &mut Window, _cx: &mut gpui::App) -> impl IntoElement {
        let viewport = self.handle.bounds().size;
        if viewport.width <= Pixels::ZERO || viewport.height <= Pixels::ZERO {
            window.request_animation_frame();
            return div().into_any_element();
        }
        let viewport = (f32::from(viewport.width), f32::from(viewport.height));
        let (width, height) = super::super::file_render_support::fitted_image_box(
            self.dimensions,
            viewport,
            self.transform.scale,
            self.transform.rotation_degrees,
        );
        let content_width = viewport.0.max(width + 64.0);
        let content_height = viewport.1.max(height + 64.0);
        div()
            .relative()
            .flex_none()
            .w(px(content_width))
            .h(px(content_height))
            .child(
                crate::user_images::backend_img(self.image)
                    .revision(self.revision)
                    .rotated(self.transform.rotation_degrees)
                    .id("file-image-animation")
                    .absolute()
                    .left(px((content_width - width) / 2.0))
                    .top(px((content_height - height) / 2.0))
                    .w(px(width))
                    .h(px(height)),
            )
            .into_any_element()
    }
}

#[derive(IntoElement)]
struct CodeLineViewport {
    lines: Arc<Vec<String>>,
    hash: u64,
    state: ListState,
    scroll: ScrollHandle,
    scrollbar: bool,
}

impl RenderOnce for CodeLineViewport {
    fn render(self, window: &mut Window, _cx: &mut gpui::App) -> impl IntoElement {
        let width = window.with_global_id("file-line-width".into(), |id, window| {
            window.with_element_state(id, |cached: Option<(u64, f32)>, window| {
                let cached = cached
                    .filter(|(hash, _)| *hash == self.hash)
                    .unwrap_or_else(|| {
                        let text = window.text_system();
                        let font = text.resolve_font(&p::mono_font());
                        let mut advances = HashMap::new();
                        let width = self
                            .lines
                            .iter()
                            .map(|line| {
                                line.chars()
                                    .map(|character| {
                                        let (character, count) = if character == '\t' {
                                            (' ', 4.0)
                                        } else {
                                            (character, 1.0)
                                        };
                                        let advance =
                                            advances.entry(character).or_insert_with(|| {
                                                text.advance(font, px(11.5), character)
                                                    .map(|advance| f32::from(advance.width))
                                                    .unwrap_or_else(|_| {
                                                        let label = SharedString::from(
                                                            character.to_string(),
                                                        );
                                                        let run =
                                                            window.text_style().to_run(label.len());
                                                        f32::from(
                                                            text.shape_line(
                                                                label,
                                                                px(11.5),
                                                                &[run],
                                                                None,
                                                            )
                                                            .width,
                                                        )
                                                    })
                                            });
                                        *advance * count
                                    })
                                    .sum::<f32>()
                            })
                            .fold(0.0_f32, f32::max);
                        (self.hash, width + 64.0)
                    });
                (cached.1, cached)
            })
        });
        let lines = self.lines;
        gpui::div()
            .relative()
            .flex_1()
            .min_h_0()
            .font_family(p::MONO_FONT)
            .text_size(px(11.5))
            .child(
                gpui::div()
                    .id("file-code-horizontal-scroll")
                    .size_full()
                    .horizontal_scroll()
                    .track_scroll(&self.scroll)
                    .child(
                        gpui::div().w(px(width)).min_w_full().h_full().child(
                            list(self.state.clone(), move |index, _window, _cx| {
                                gpui::div()
                                    .h(px(20.0))
                                    .min_w_full()
                                    .flex()
                                    .child(
                                        gpui::div()
                                            .w(px(54.0))
                                            .flex_none()
                                            .pr(px(10.0))
                                            .text_right()
                                            .text_color(p::muted())
                                            .child((index + 1).to_string()),
                                    )
                                    .child(
                                        gpui::div()
                                            .flex_none()
                                            .whitespace_nowrap()
                                            .child(preserve_code_line_whitespace(&lines[index])),
                                    )
                                    .into_any_element()
                            })
                            .size_full(),
                        ),
                    ),
            )
            .when(self.scrollbar, |body| {
                body.child(
                    super::super::render::list_scrollbar("file-lines-scrollbar", self.state)
                        .follow_horizontal_scroll(&self.scroll),
                )
            })
    }
}
