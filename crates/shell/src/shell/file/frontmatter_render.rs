use super::super::*;

impl ChroShell {
    pub(in crate::shell) fn file_frontmatter_editor_content(
        &self,
        _path: &str,
        _detail: &str,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let editor = self.file_editor_sessions.get(resource)?;
        let frontmatter = self.file_views.frontmatter_editors.get(resource)?;
        let title_input = frontmatter.title_input.clone();
        let title_error = frontmatter.title_error.clone();
        let properties = frontmatter
            .document
            .properties
            .iter()
            .map(|(key, value)| {
                (
                    key.clone(),
                    value.kind_label(),
                    value.display(),
                    frontmatter.property_inputs.get(key).cloned(),
                )
            })
            .collect::<Vec<_>>();
        let body_input = frontmatter.body_input.clone();
        let new_property_input = frontmatter.new_property_input.clone();
        let parse_error = frontmatter.document.parse_error.clone();
        let save_error = editor.doc().last_error().map(str::to_string);
        let source_mode = self.file_views.frontmatter_source.contains(resource);
        let expanded = !self.file_views.frontmatter_collapsed.contains(resource);
        let adding_property = self.file_views.frontmatter_adding.contains(resource);
        let controls = FrontmatterHeaderControls::new(source_mode, expanded, adding_property);
        #[cfg(not(target_arch = "wasm32"))]
        let native_editor = self.native_markdown_content(resource, cx);
        #[cfg(target_arch = "wasm32")]
        let native_editor: Option<AnyElement> = None;
        let native_editor_available = native_editor.is_some();
        let find_bar = self.file_editor_find_bar(resource, cx);
        let collapse_resource = resource.clone();
        let source_resource = resource.clone();
        let start_add_resource = resource.clone();
        let cancel_add_resource = resource.clone();
        let focus_new_property_input = new_property_input.clone();
        let scroll_id = SharedString::from(format!(
            "markdown-document-scroll-{}",
            stable_text_hash(&resource.relative_path)
        ));
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .bg(gpui::rgb(super::markdown_background(self.current_dark)))
                .relative()
                // Floats over the page so appearing never shifts the text.
                .children(self.file_changes_toggle(resource, cx).map(|toggle| {
                    div().absolute().top(px(8.0)).right(px(16.0)).child(toggle)
                }))
                .child(
                    div()
                        .id(scroll_id.clone())
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .py(px(super::MARKDOWN_PADDING_Y))
                        .child(
                            div()
                                .w_full()
                                .max_w(px(800.0))
                                .mx_auto()
                                .px(px(super::MARKDOWN_PADDING_X))
                                .flex_1()
                                .min_h_0()
                                .flex()
                                .flex_col()
                                .when_some(find_bar, |column, find_bar| column.child(find_bar))
                                .child(
                                    input_chrome(&title_input, cx)
                                        .w_full()
                                        .pb(px(4.0))
                                        .border_b_1()
                                        .border_color(if title_error.is_some() {
                                            p::error_text()
                                        } else {
                                            gpui::rgba(0x00000000)
                                        })
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .child(title_input),
                                )
                                .when_some(title_error, |column, error| {
                                    column.child(
                                        div()
                                            .mt(px(3.0))
                                            .text_size(px(12.0))
                                            .text_color(p::error_text())
                                            .child(error),
                                    )
                                })
                                .child(
                                    div()
                                        .mt(px(12.0))
                                        .flex()
                                        .items_center()
                                        .child(
                                            div()
                                                .id("file-frontmatter-collapse-toggle")
                                                .flex_1()
                                                .h(px(28.0))
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .px(px(8.0))
                                                .text_size(px(11.0))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(p::muted())
                                                .when(!source_mode, |header| {
                                                    header.cursor_pointer().hover(|style| style.bg(p::hover()))
                                                        .on_click(cx.listener(move |shell, _event, _window, cx| {
                                                            if !shell.file_views.frontmatter_collapsed.insert(collapse_resource.clone()) {
                                                                shell.file_views.frontmatter_collapsed.remove(&collapse_resource);
                                                            }
                                                            cx.notify();
                                                        }))
                                                })
                                                .when(!source_mode, |header| {
                                                    header.child(crate::icons::disclosure_chevron(expanded, 13.5, p::muted(), crate::motion::Motion::new(150, crate::motion::ui_standard_ease)))
                                                })
                                                .child(if source_mode {
                                                    format!("{} ({})", self.text(T::FileProperties), self.text(T::FilePropertySource))
                                                } else {
                                                    self.text(T::FileProperties).to_string()
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("file-frontmatter-source-toggle")
                                                .size(px(24.0))
                                                .mr(px(4.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .rounded(px(4.0))
                                                .cursor_pointer()
                                                .hover(|style| style.bg(p::hover()))
                                                .on_click(cx.listener(
                                                    move |shell, _event, _window, cx| {
                                                        if !shell.file_views.frontmatter_source
                                                            .insert(source_resource.clone())
                                                        {
                                                            shell.file_views.frontmatter_source
                                                                .remove(&source_resource);
                                                        }
                                                        cx.notify();
                                                    },
                                                ))
                                                .child(icon(
                                                    controls.source_icon,
                                                    13.5,
                                                    p::muted(),
                                                )),
                                        ),
                                )
                                .when(controls.properties, |column| {
                                    column.child(
                                        div()
                                            .px(px(8.0))
                                            .pb(px(8.0))
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.0))
                                            .children(properties.into_iter().map(
                                                |(key, kind, display, input)| {
                                                    let remove_resource = resource.clone();
                                                    let remove_key = key.clone();
                                                    let value: AnyElement = match input {
                                                        Some(input) => div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .child(text_field(input, cx))
                                                            .into_any_element(),
                                                        None => div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .max_h(px(120.0))
                                                            .overflow_hidden()
                                                            .px(px(7.0))
                                                            .py(px(5.0))
                                                            .rounded(px(4.0))
                                                            .bg(p::hover())
                                                            .text_size(px(11.0))
                                                            .text_color(p::muted())
                                                            .child(display)
                                                            .into_any_element(),
                                                    };
                                                    div()
                                                        .min_h(px(36.0))
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(6.0))
                                                        .rounded(px(4.0))
                                                        .px(px(4.0))
                                                        .hover(|style| style.bg(p::hover()))
                                                        .child(icon("type", 13.0, p::muted()))
                                                        .child(
                                                            div()
                                                                .w(px(112.0))
                                                                .min_w_0()
                                                                .flex()
                                                                .flex_col()
                                                                .child(
                                                                    div()
                                                                        .truncate()
                                                                        .text_size(px(11.0))
                                                                        .font_weight(
                                                                            gpui::FontWeight::MEDIUM,
                                                                        )
                                                                        .child(key),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_size(px(9.0))
                                                                        .text_color(p::muted())
                                                                        .child(kind),
                                                                ),
                                                        )
                                                        .child(value)
                                                        .child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "remove-frontmatter-{}-{}",
                                                                    stable_text_hash(
                                                                        &remove_resource.relative_path
                                                                    ),
                                                                    stable_text_hash(&remove_key)
                                                                )))
                                                                .size(px(20.0))
                                                                .flex()
                                                                .items_center()
                                                                .justify_center()
                                                                .rounded(px(4.0))
                                                                .cursor_pointer()
                                                                .hover(|style| style.bg(p::hover()))
                                                                .on_click(cx.listener(
                                                                    move |shell,
                                                                          _event,
                                                                          _window,
                                                                          cx| {
                                                                        shell.remove_file_frontmatter_property(
                                                                            remove_resource.clone(),
                                                                            remove_key.clone(),
                                                                            cx,
                                                                        )
                                                                    },
                                                                ))
                                                                .child(icon("trash-2", 12.0, p::muted())),
                                                        )
                                                },
                                            ))
                                            .when(controls.cancel, |properties| {
                                                properties.child(
                                                div()
                                                    .h(px(28.0))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.0))
                                                    .child(div().flex_1().child(text_field(new_property_input, cx)))
                                                    .child(
                                                        div()
                                                            .id("cancel-frontmatter-property")
                                                            .size(px(26.0))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .rounded(px(4.0))
                                                            .cursor_pointer()
                                                            .hover(|style| style.bg(p::hover()))
                                                            .on_click(cx.listener(
                                                                move |shell,
                                                                      _event,
                                                                      _window,
                                                                      cx| {
                                                                    shell.cancel_new_file_frontmatter_property(
                                                                        cancel_add_resource.clone(),
                                                                        cx,
                                                                    )
                                                                },
                                                            ))
                                                            .child(icon("x", 13.5, p::muted())),
                                                    ),
                                                )
                                            })
                                            .when(controls.add, |properties| {
                                                properties.child(
                                                    div()
                                                        .id("start-add-frontmatter-property")
                                                        .mt(px(3.0))
                                                        .h(px(28.0))
                                                        .w_full()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(4.0))
                                                        .px(px(4.0))
                                                        .rounded(px(4.0))
                                                        .cursor_pointer()
                                                        .text_size(px(11.0))
                                                        .text_color(p::muted())
                                                        .hover(|style| {
                                                            style
                                                                .bg(p::hover())
                                                                .text_color(p::text())
                                                        })
                                                        .on_click(cx.listener(
                                                            move |shell, _event, window, cx| {
                                                                shell.file_views.frontmatter_adding.insert(
                                                                    start_add_resource.clone(),
                                                                );
                                                                let input =
                                                                    focus_new_property_input.clone();
                                                                window.defer(cx, move |window, cx| {
                                                                    input
                                                                        .read(cx)
                                                                        .focus_handle()
                                                                        .focus(window, cx)
                                                                });
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(icon("plus", 13.5, p::muted()))
                                                        .child(self.text(T::FilePropertyAdd)),
                                                )
                                            }),
                                    )
                                })
                                .when_some(parse_error, |column, error| {
                                    column.child(
                                        div()
                                            .mt(px(6.0))
                                            .p(px(8.0))
                                            .rounded(px(6.0))
                                            .bg(p::error_bg())
                                            .text_size(px(10.5))
                                            .text_color(p::error_text())
                                            .child(if self.locale() == Locale::Ja {
                                                format!("YAML ヘッダーの形式が正しくありません（{error}）")
                                            } else {
                                                format!("Invalid YAML frontmatter: {error}")
                                            }),
                                    )
                                })
                                .when_some(save_error, |column, error| {
                                    column.child(
                                        div()
                                            .mt(px(6.0))
                                            .p(px(8.0))
                                            .rounded(px(6.0))
                                            .bg(p::error_bg())
                                            .text_size(px(10.5))
                                            .text_color(p::error_text())
                                            .child(save_failure_message(self.locale(), &error)),
                                    )
                                })
                                .when_some(native_editor, |column, editor| {
                                    column.child(
                                        div()
                                            .mt(px(16.0))
                                            .flex_1()
                                            .min_h_0()
                                            .flex()
                                            .flex_col()
                                            .child(editor),
                                    )
                                })
                                .when(!native_editor_available, |column| {
                                    column.child(
                                        div()
                                            .mt(px(16.0))
                                            .flex_1()
                                            .min_h_0()
                                            .font_family(p::FONT)
                                            .text_size(px(13.0))
                                            .child(body_input),
                                    )
                                }),
                        ),
                )
                .into_any_element(),
        )
    }
}
