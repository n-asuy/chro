use super::*;

impl ChroShell {
    pub(super) fn raw_log_entry(
        &self,
        tab_id: Option<TabId>,
        content: &str,
        error: bool,
    ) -> AnyElement {
        let localized = crate::cloud_sessions::message_key(content).map(|key| self.text(key));
        let content = localized.unwrap_or(content);
        let parsed = terminal_core::parse_ansi_text(content);
        let fallback_color = if error && !parsed.has_ansi {
            p::deleted()
        } else {
            p::text()
        };
        let runs = ansi_log_highlight_runs(&parsed, fallback_color, p::canvas());
        let styled = if let Some(tab_id) = tab_id {
            self.selectable_highlighted_text(tab_id, &parsed.text, runs)
        } else {
            StyledText::new(SharedString::from(parsed.text)).with_highlights(runs)
        };
        div()
            .w_full()
            .min_w_0()
            .px(px(16.0))
            .py(px(4.0))
            .text_size(px(14.0))
            .line_height(px(20.0))
            .font_family(p::MONO_FONT)
            .text_color(fallback_color)
            .child(styled)
            .into_any_element()
    }

    pub(super) fn diagnostic_raw_log_entry(
        &self,
        label: &str,
        content: &str,
        error: bool,
    ) -> AnyElement {
        div()
            .w_full()
            .rounded(px(7.0))
            .border_1()
            .border_color(if error {
                p::deleted()
            } else {
                p::card_border()
            })
            .bg(p::hover())
            .px(px(10.0))
            .py(px(8.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .text_size(px(9.5))
                    .text_color(p::muted())
                    .child(label.to_string()),
            )
            .child(self.raw_log_entry(None, content, error))
            .into_any_element()
    }

    pub(super) fn compact_system_annotation(&self, content: &str) -> AnyElement {
        let divider = || div().h(px(1.0)).flex_1().bg(p::card_border_alpha(0.72));
        div()
            .w_full()
            .h(px(24.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(divider())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p::muted())
                    .child(icon("chevrons-down-up", 11.5, p::muted()))
                    .child(content.trim().to_string()),
            )
            .child(divider())
            .into_any_element()
    }

    /// Collapsed annotations paint a bounded summary for selection and Find.
    pub(super) fn annotation_visible_text(&self, key: &str, content: &str) -> String {
        if annotation_is_multiline(content)
            && !self.conversation_views.expanded_step_entries.contains(key)
        {
            return collapsed_annotation_text(content);
        }
        content.to_string()
    }

    fn toggle_annotation(&mut self, key: &str, cx: &mut Context<Self>) {
        if !self.conversation_views.expanded_step_entries.remove(key) {
            self.conversation_views
                .expanded_step_entries
                .insert(key.to_string());
        }
        self.recompute_open_conversation_finds(cx);
        cx.notify();
    }

    pub(super) fn collapsible_annotation(
        &self,
        key: &str,
        content: &str,
        error: bool,
        error_type: Option<&backend_protocol::NormalizedEntryError>,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self.conversation_views.expanded_step_entries.contains(key);
        let multiline = annotation_is_multiline(content);
        let visible = self.annotation_visible_text(key, content);
        let toggle_key = key.to_string();
        let shell = cx.weak_entity();
        let retry_prompt = match error_type {
            Some(backend_protocol::NormalizedEntryError::MalformedToolCall) => Some(
                "Your previous tool call was malformed and did not run, so the turn stopped. Re-issue that tool call as a proper tool call and continue from where you left off.",
            ),
            Some(backend_protocol::NormalizedEntryError::ApiError) => Some(
                "The previous turn stopped on a server-side API error before doing any work. Continue from where you left off.",
            ),
            _ => None,
        };
        let body_key = key.to_string();
        let body_shell = cx.weak_entity();
        div()
            .id(SharedString::from(format!("annotation-card-{key}")))
            .when(multiline, |card| {
                card.cursor_pointer()
                    .on_click(move |event: &ClickEvent, _, cx| {
                        if !event.standard_click() {
                            return;
                        }
                        let _ = body_shell.update(cx, |shell, cx| {
                            shell.toggle_annotation(&body_key, cx);
                        });
                    })
            })
            .w_full()
            .rounded(px(7.0))
            .border_1()
            .border_color(if error {
                p::deleted()
            } else {
                p::card_border()
            })
            .px(px(10.0))
            .py(px(8.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(self.markdown_body(tab_id, &visible, cx))
            .when(multiline, |card| {
                card.child(
                    div()
                        .id(SharedString::from(format!("toggle-annotation-{key}")))
                        .text_size(px(10.5))
                        .text_color(p::muted())
                        .cursor_pointer()
                        .on_click(move |_event, _window, cx| {
                            cx.stop_propagation();
                            let _ = shell.update(cx, |shell, cx| {
                                shell.toggle_annotation(&toggle_key, cx);
                            });
                        })
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(crate::icons::disclosure_chevron(
                            expanded,
                            12.0,
                            p::muted(),
                            crate::motion::Motion::new(150, tailwind_ease_out),
                        ))
                        .child(if expanded {
                            self.text(T::TranscriptShowLess)
                        } else {
                            self.text(T::TranscriptShowDetails)
                        }),
                )
            })
            .when_some(retry_prompt, |card, prompt| {
                let retry_shell = cx.weak_entity();
                card.child(
                    div()
                        .id(SharedString::from(format!("retry-conversation-{key}")))
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(5.0))
                        .border_1()
                        .border_color(p::deleted())
                        .text_size(px(11.0))
                        .text_color(p::deleted())
                        .cursor_pointer()
                        .hover(|style| style.bg(p::primary_alpha(0.06)))
                        .on_click(move |_event, _window, cx| {
                            let _ = retry_shell.update(cx, |shell, cx| {
                                shell.retry_conversation_turn(tab_id, prompt, cx);
                            });
                        })
                        .child(icon("refresh-cw", 12.0, p::deleted()))
                        .child(self.text(T::UploadsRetryButton)),
                )
            })
            .into_any_element()
    }
}
