//! Command palette rendering.

use super::*;

impl ChroShell {
    fn command_palette_footer(&self, active_item: Option<&PaletteItem>) -> AnyElement {
        let action = if matches!(active_item, Some(PaletteItem::Command(_))) {
            self.text(T::CommandPaletteRunAction)
        } else {
            self.text(T::CommandPaletteOpenAction)
        };
        div()
            .h(px(36.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_between()
            .px(px(12.0))
            .border_t_1()
            .border_color(p::card_border())
            .text_size(px(11.0))
            .text_color(p::muted())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(palette_footer_action(vec!["↵"], action))
                    .child(palette_footer_action(
                        vec!["↑", "↓"],
                        self.text(T::CommandPaletteNavigate),
                    )),
            )
            .child(palette_footer_action(
                vec!["esc"],
                self.text(T::CommandPaletteCloseAction),
            ))
            .into_any_element()
    }

    pub(super) fn command_palette(
        &self,
        sections: Vec<PaletteSection>,
        active_index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let top = f32::from(window.viewport_size().height) * 0.10;
        let flat_items = sections
            .iter()
            .flat_map(|section| section.items.iter().cloned())
            .collect::<Vec<_>>();
        let active_item = flat_items.get(active_index).cloned();
        let shows_preview = true;
        let active_preview = match &active_item {
            Some(PaletteItem::Session(session)) => session
                .id
                .parse::<TaskId>()
                .ok()
                .and_then(|task_id| self.sessions.read(cx).task_previews().get(&task_id))
                .filter(|preview| {
                    preview.updated_at == session.updated_at
                        && preview.awaiting_input == session.needs_input
                })
                .cloned(),
            _ => None,
        };
        let mut row_index = 0usize;
        let mut rows = Vec::new();
        let mut active_child = None;
        for section in sections {
            rows.push(
                div()
                    .px(px(9.0))
                    .pb(px(4.0))
                    .pt(px(8.0))
                    .text_size(px(11.0))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p::muted())
                    .child(
                        self.text(crate::workspace_shell::palette_section_key(section.id))
                            .to_uppercase(),
                    )
                    .into_any_element(),
            );
            for item in section.items {
                let index = row_index;
                row_index += 1;
                let active = index == active_index;
                if active {
                    active_child = Some(rows.len());
                }
                let stable_id = item.stable_id();
                let label = item.label().to_string();
                let detail = match &item {
                    PaletteItem::Session(session) => session.project_name.clone(),
                    _ => None,
                };
                let (icon_name, icon_color) = match &item {
                    PaletteItem::Command(_) => ("pencil", p::muted()),
                    PaletteItem::Project(_) => ("folder", p::muted()),
                    PaletteItem::Session(session) if session.cleaned => {
                        ("circle-slash", p::muted())
                    }
                    PaletteItem::Session(session) if session.failed => {
                        ("triangle-alert", p::warning())
                    }
                    PaletteItem::Session(session) if session.completed => {
                        ("circle-filled", p::blue())
                    }
                    PaletteItem::Session(_) => ("circle", p::muted()),
                };
                let leading = match &item {
                    PaletteItem::Session(session) => session
                        .id
                        .parse::<TaskId>()
                        .ok()
                        .and_then(|id| self.sessions.read(cx).display_task(id))
                        .map(|task| self.session_leading_marker(&task, cx)),
                    _ => None,
                }
                .unwrap_or_else(|| icon(icon_name, 14.0, icon_color).into_any_element());
                let right_indicator = match &item {
                    PaletteItem::Session(session) if session.running => {
                        Some(if session.needs_input {
                            icon("pause", 13.0, p::warning()).into_any_element()
                        } else {
                            crate::icons::spinner(13.0, p::blue())
                        })
                    }
                    PaletteItem::Session(session) => session
                        .updated_at
                        .parse::<chrono::DateTime<chrono::Utc>>()
                        .ok()
                        .map(|updated_at| {
                            div()
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .child(backend_protocol::relative_time(updated_at, self.utc_now()))
                                .into_any_element()
                        }),
                    _ => None,
                };
                rows.push(
                    div()
                        .id(SharedString::from(stable_id))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .min_h(px(32.0))
                        .px(px(8.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .text_size(px(14.0))
                        .cursor_pointer()
                        .when(active, |row| row.bg(p::workspace_bg()))
                        .on_mouse_move(cx.surface_listener(
                            move |shell, _event: &MouseMoveEvent, _window, cx| {
                                shell.hover_palette_index(index, cx)
                            },
                        ))
                        .on_click(cx.surface_listener(move |shell, _event, window, cx| {
                            shell.workspace.command_palette.active_index = index;
                            shell.activate_palette_selection(window, cx);
                        }))
                        .child(leading)
                        .child(div().min_w_0().flex_1().truncate().child(label))
                        .when_some(detail, |row, detail| {
                            row.child(
                                div()
                                    .max_w(px(150.0))
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(p::muted())
                                    .child(detail),
                            )
                        })
                        .when_some(right_indicator, |row, indicator| row.child(indicator))
                        .into_any_element(),
                );
            }
        }
        if let Some(child) = active_child.filter(|_| self.palette_reveal_active.take()) {
            self.palette_results_scroll.scroll_to_item(child);
        }

        let palette_width = 1040.0;
        let palette_height = 560.0;
        let preview = shows_preview.then(|| {
            self.command_palette_preview(
                active_item.clone(),
                active_preview,
                self.text(T::CommandPaletteRunHint),
                self.text(T::CommandPaletteOpenHint),
                self.text(T::CommandPaletteNoSelection),
                cx,
            )
        });
        let mut palette_border = p::card_border();
        palette_border.a *= 0.78;
        let dialog = div()
            .id("command-palette")
            .w_full()
            .max_w(px(palette_width))
            .h(px(palette_height))
            .max_h(relative(0.75))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(12.0))
            .border_1()
            .border_color(palette_border)
            .bg(p::card_bg())
            .shadow_lg()
            .on_click(|_event, _window, cx| cx.stop_propagation())
            .child(
                search_header(&self.palette_input, cx)
                    .rounded_t(px(11.0))
                    .h(px(48.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(16.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .child(icon("search", 16.0, p::muted()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(14.0))
                            .child(AnyView::from(self.palette_input.clone())),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .id("command-palette-results")
                            .flex_1()
                            .min_w_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.palette_results_scroll)
                            .p(px(8.0))
                            .when(rows.is_empty(), |list| {
                                list.child(
                                    div()
                                        .py(px(40.0))
                                        .text_center()
                                        .text_size(px(12.0))
                                        .text_color(p::muted())
                                        .child(self.text(T::CommandPaletteEmpty)),
                                )
                            })
                            .children(rows),
                    )
                    .when_some(preview, |body, preview| body.child(preview)),
            )
            .child(self.command_palette_footer(active_item.as_ref()));
        let dialog_motion = div()
            .w_full()
            .flex()
            .justify_center()
            .child(self.laid_out_for(
                vec!["overlay.command-palette".into()],
                dialog.palette_content_motion(),
            ));
        let backdrop = div()
            .id("command-palette-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_start()
            .justify_center()
            .px(px(16.0))
            .pt(px(top))
            .backdrop_motion(p::command_palette_backdrop())
            .on_click(cx.surface_listener(|shell, _event, window, cx| {
                shell.close_command_palette(window, cx);
            }))
            .child(dialog_motion);
        backdrop.into_any_element()
    }
}

fn palette_footer_action(keys: Vec<&'static str>, label: &'static str) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .children(keys.into_iter().map(palette_keycap)),
        )
        .child(label)
        .into_any_element()
}

fn palette_keycap(label: &'static str) -> AnyElement {
    div()
        .h(px(16.0))
        .min_w(px(16.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.0))
        .border_1()
        .border_color(p::card_border())
        .bg(p::workspace_bg())
        .px(px(4.0))
        .text_size(px(10.0))
        .text_color(p::muted())
        .child(label)
        .into_any_element()
}
