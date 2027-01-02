use super::super::*;

impl ChroShell {
    pub(super) fn cbase_cell_display(
        &self,
        property_type: backend_protocol::CbasePropertyType,
        value: serde_json::Value,
    ) -> AnyElement {
        if value.is_null() || value.as_str() == Some("") {
            return div().text_color(p::muted()).child(" ").into_any_element();
        }
        match property_type {
            backend_protocol::CbasePropertyType::Checkbox => {
                let checked = value.as_bool().unwrap_or(false);
                div()
                    .size(px(16.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(if checked { p::blue() } else { p::card_border() })
                    .bg(if checked { p::blue() } else { p::card_bg() })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(checked, |box_element| {
                        box_element.child(icon("check", 11.0, p::canvas()))
                    })
                    .into_any_element()
            }
            backend_protocol::CbasePropertyType::Select => div()
                .max_w_full()
                .rounded_full()
                .bg(p::hover())
                .px(px(8.0))
                .py(px(1.0))
                .truncate()
                .text_size(px(11.5))
                .text_color(p::muted())
                .child(knowledge_view::format_property_value(&value))
                .into_any_element(),
            backend_protocol::CbasePropertyType::MultiSelect => {
                let values = value.as_array().cloned().unwrap_or_else(|| vec![value]);
                div()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.0))
                    .children(values.into_iter().map(|value| {
                        div()
                            .rounded_full()
                            .bg(p::hover())
                            .px(px(8.0))
                            .py(px(1.0))
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .child(knowledge_view::format_property_value(&value))
                    }))
                    .into_any_element()
            }
            backend_protocol::CbasePropertyType::Date => {
                use chrono::Datelike as _;
                let label =
                    knowledge_view::format_date_label(&value, self.utc_now().date_naive().year())
                        .unwrap_or_else(|| knowledge_view::format_property_value(&value));
                div()
                    .truncate()
                    .text_color(p::muted())
                    .child(label)
                    .into_any_element()
            }
            backend_protocol::CbasePropertyType::Number => div()
                .w_full()
                .text_right()
                .truncate()
                .text_color(p::muted())
                .child(knowledge_view::format_property_value(&value))
                .into_any_element(),
            backend_protocol::CbasePropertyType::Url => div()
                .truncate()
                .text_color(p::blue())
                .child(knowledge_view::format_property_value(&value))
                .into_any_element(),
            backend_protocol::CbasePropertyType::Text => div()
                .truncate()
                .child(knowledge_view::format_property_value(&value))
                .into_any_element(),
        }
    }

    pub(super) fn cbase_table_row(
        &self,
        render_context: CbaseTableRenderContext,
        row_index: usize,
        row: backend_protocol::CbaseRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let CbaseTableRenderContext {
            resource,
            columns,
            properties,
            row_height,
        } = render_context;
        let (focused, editing) = self
            .knowledge_views
            .sessions
            .get(&resource)
            .map(|session| {
                (
                    session.focused,
                    session.editor.as_ref().map(|editor| editor.snapshot()),
                )
            })
            .unwrap_or((None, None));
        let table_focus = self
            .knowledge_views
            .sessions
            .get(&resource)
            .map(|session| session.focus.clone());
        let row_path = row.file_path.clone();
        div()
            .id(SharedString::from(format!(
                "cbase-row-{}-{}",
                stable_text_hash(&resource.relative_path),
                stable_text_hash(&row_path)
            )))
            .min_h(px(row_height))
            .min_w_full()
            .flex()
            .children(columns.iter().enumerate().map(|(column_index, column)| {
                let position = knowledge_view::CellPosition {
                    row: row_index,
                    column: column_index,
                };
                let value =
                    knowledge_view::resolve_property_value(&row, &column.property_id, &properties)
                        .unwrap_or(serde_json::Value::Null);
                let width = column.width.unwrap_or(knowledge_view::DEFAULT_COLUMN_WIDTH) as f32;
                let cell_resource = resource.clone();
                let is_focused = focused == Some(position);
                let input = editing.as_ref().and_then(|editor| {
                    (editor.position == position && editor.property_id == column.property_id)
                        .then(|| editor.input.clone())
                });
                let has_input = input.is_some();
                let select_state = editing.as_ref().and_then(|editor| {
                    (editor.position == position
                        && editor.property_id == column.property_id
                        && !editor.select_options.is_empty())
                    .then(|| {
                        (
                            editor.input.clone(),
                            editor.select_options.clone(),
                            editor.select_menu_open,
                        )
                    })
                });
                let select_editor = self.surfaces.render(
                    format!(
                        "cbase-cell-select-{}-{row_index}-{column_index}",
                        stable_text_hash(&resource.relative_path)
                    ),
                    select_state.filter(|(_, _, open)| *open),
                    POPUP_DURATION,
                    |(input, options, _)| {
                        let current = input.read(cx).content().to_owned();
                        let can_clear = !current.trim().is_empty();
                        let selected = options.iter().position(|option| option == &current);
                        let option_count = options.len();
                        let mut labels = options
                            .iter()
                            .cloned()
                            .map(SharedString::from)
                            .collect::<Vec<_>>();
                        labels.push(SharedString::from(
                            self.ui_label("Custom value…", "値を入力…"),
                        ));
                        if can_clear {
                            labels.push(SharedString::from(self.ui_label("Clear", "クリア")));
                        }
                        let toggle_shell = cx.weak_entity();
                        let toggle_resource = resource.clone();
                        let select_shell = cx.weak_entity();
                        let select_resource = resource.clone();
                        let select_options = options.clone();
                        let input_focus = input.read(cx).focus_handle();
                        let committed_focus = table_focus.clone();
                        Select::new(
                            &self.surfaces,
                            SharedString::from(format!(
                                "cbase-select-editor-{}-{row_index}-{column_index}",
                                stable_text_hash(&resource.relative_path)
                            )),
                            labels,
                            selected,
                        )
                        .placeholder(self.ui_label("Choose value", "値を選択"))
                        .open(true)
                        .on_toggle(move |open, _window, cx| {
                            let _ = toggle_shell.update(cx, |shell, cx| {
                                if let Some(editor) = shell
                                    .knowledge_views
                                    .sessions
                                    .get_mut(&toggle_resource)
                                    .and_then(|session| session.editor.as_mut())
                                {
                                    editor.select_menu_open = open;
                                    cx.notify();
                                }
                            });
                        })
                        .on_select(move |index, window, cx| {
                            if let Some(value) = select_options.get(index) {
                                let value = value.clone();
                                let _ = select_shell.update(cx, |shell, cx| {
                                    shell.commit_cbase_cell_edit(select_resource.clone(), value, cx)
                                });
                                if let Some(focus) = committed_focus.as_ref() {
                                    focus.focus(window, cx);
                                }
                            } else if index == option_count {
                                let _ = select_shell.update(cx, |shell, cx| {
                                    if let Some(editor) = shell
                                        .knowledge_views
                                        .sessions
                                        .get_mut(&select_resource)
                                        .and_then(|session| session.editor.as_mut())
                                    {
                                        editor.select_menu_open = false;
                                        cx.notify();
                                    }
                                });
                                input_focus.focus(window, cx);
                            } else if can_clear && index == option_count + 1 {
                                let _ = select_shell.update(cx, |shell, cx| {
                                    shell.commit_cbase_cell_edit(
                                        select_resource.clone(),
                                        String::new(),
                                        cx,
                                    )
                                });
                                if let Some(focus) = committed_focus.as_ref() {
                                    focus.focus(window, cx);
                                }
                            }
                        })
                        .into_any_element()
                    },
                );
                let has_select_editor = select_editor.is_some();
                let date_state = editing.as_ref().and_then(|editor| {
                    (editor.position == position
                        && editor.property_id == column.property_id
                        && editor.property_type == backend_protocol::CbasePropertyType::Date
                        && editor.date_picker_open)
                        .then(|| (editor.input.clone(), editor.date_month))
                });
                let date_editor_id = row_index
                    .saturating_mul(columns.len().max(1))
                    .saturating_add(column_index);
                let date_editor = self.surfaces.render(
                    format!(
                        "cbase-cell-date-{}-{row_index}-{column_index}",
                        stable_text_hash(&resource.relative_path)
                    ),
                    date_state,
                    POPUP_DURATION,
                    |(input, month)| {
                        use chrono::Datelike as _;

                        const MONTHS: [&str; 12] = [
                            "January",
                            "February",
                            "March",
                            "April",
                            "May",
                            "June",
                            "July",
                            "August",
                            "September",
                            "October",
                            "November",
                            "December",
                        ];
                        let weekdays = if self.locale() == Locale::Ja {
                            ["日", "月", "火", "水", "木", "金", "土"]
                        } else {
                            ["S", "M", "T", "W", "T", "F", "S"]
                        };

                        let current = input.read(cx).content().to_owned();
                        let can_clear = !current.trim().is_empty();
                        let previous_resource = resource.clone();
                        let next_resource = resource.clone();
                        let custom_resource = resource.clone();
                        let clear_resource = resource.clone();
                        let restored_focus = table_focus.clone();
                        let day_resource = resource.clone();
                        let day_focus = table_focus.clone();
                        let days = knowledge_view::date_picker_days(month);
                        div()
                            .absolute()
                            .top(px(row_height - 4.0))
                            .left(px(4.0))
                            .w(px(210.0))
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::canvas())
                            .p(px(6.0))
                            .shadow_lg()
                            .child(
                                div()
                                    .h(px(28.0))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .id(("cbase-date-previous", date_editor_id))
                                            .size(px(24.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.0))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(p::hover()))
                                            .on_click(cx.surface_listener(
                                                move |shell, _event, _window, cx| {
                                                    shell.shift_cbase_date_picker_month(
                                                        previous_resource.clone(),
                                                        -1,
                                                        cx,
                                                    )
                                                },
                                            ))
                                            .child(icon("chevron-left", 13.0, p::muted())),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .child(if self.locale() == Locale::Ja {
                                                format!("{}年{}月", month.year(), month.month())
                                            } else {
                                                format!(
                                                    "{} {}",
                                                    MONTHS[month.month0() as usize],
                                                    month.year()
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id(("cbase-date-next", date_editor_id))
                                            .size(px(24.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(4.0))
                                            .cursor_pointer()
                                            .hover(|style| style.bg(p::hover()))
                                            .on_click(cx.surface_listener(
                                                move |shell, _event, _window, cx| {
                                                    shell.shift_cbase_date_picker_month(
                                                        next_resource.clone(),
                                                        1,
                                                        cx,
                                                    )
                                                },
                                            ))
                                            .child(icon("chevron-right", 13.0, p::muted())),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_wrap()
                                    .children(weekdays.into_iter().enumerate().map(
                                        |(index, label)| {
                                            div()
                                                .id(("cbase-date-weekday", index))
                                                .w(px(28.0))
                                                .h(px(20.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(9.5))
                                                .text_color(p::muted())
                                                .child(label)
                                        },
                                    ))
                                    .children(days.into_iter().enumerate().map(|(index, date)| {
                                        let selected = date.is_some_and(|date| {
                                            current == date.format("%Y-%m-%d").to_string()
                                        });
                                        let commit_resource = day_resource.clone();
                                        let commit_focus = day_focus.clone();
                                        div()
                                            .id(("cbase-date-day", index))
                                            .w(px(28.0))
                                            .h(px(25.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .rounded(px(5.0))
                                            .text_size(px(10.5))
                                            .text_color(if selected {
                                                p::canvas()
                                            } else {
                                                p::text()
                                            })
                                            .when(selected, |cell| cell.bg(p::blue()))
                                            .when_some(date, |cell, date| {
                                                let value = date.format("%Y-%m-%d").to_string();
                                                cell.cursor_pointer()
                                                    .when(!selected, |cell| {
                                                        cell.hover(|style| style.bg(p::hover()))
                                                    })
                                                    .on_click(cx.surface_listener(
                                                        move |shell, _event, window, cx| {
                                                            shell.commit_cbase_cell_edit(
                                                                commit_resource.clone(),
                                                                value.clone(),
                                                                cx,
                                                            );
                                                            if let Some(focus) =
                                                                commit_focus.as_ref()
                                                            {
                                                                focus.focus(window, cx);
                                                            }
                                                        },
                                                    ))
                                                    .child(date.day().to_string())
                                            })
                                    })),
                            )
                            .child(
                                div()
                                    .mt(px(4.0))
                                    .pt(px(4.0))
                                    .border_t_1()
                                    .border_color(p::card_border())
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .id(("cbase-date-custom", date_editor_id))
                                            .h(px(24.0))
                                            .flex()
                                            .items_center()
                                            .rounded(px(4.0))
                                            .px(px(6.0))
                                            .cursor_pointer()
                                            .text_size(px(10.5))
                                            .text_color(p::muted())
                                            .hover(|style| {
                                                style.bg(p::hover()).text_color(p::text())
                                            })
                                            .on_click(cx.surface_listener(
                                                move |shell, _event, window, cx| {
                                                    shell.show_cbase_custom_date_input(
                                                        custom_resource.clone(),
                                                        window,
                                                        cx,
                                                    )
                                                },
                                            ))
                                            .child(self.ui_label("Custom date…", "日付を入力…")),
                                    )
                                    .when(can_clear, |footer| {
                                        footer.child(
                                            div()
                                                .id(("cbase-date-clear", date_editor_id))
                                                .h(px(24.0))
                                                .flex()
                                                .items_center()
                                                .rounded(px(4.0))
                                                .px(px(6.0))
                                                .cursor_pointer()
                                                .text_size(px(10.5))
                                                .text_color(p::muted())
                                                .hover(|style| {
                                                    style.bg(p::hover()).text_color(p::text())
                                                })
                                                .on_click(cx.surface_listener(
                                                    move |shell, _event, window, cx| {
                                                        shell.commit_cbase_cell_edit(
                                                            clear_resource.clone(),
                                                            String::new(),
                                                            cx,
                                                        );
                                                        if let Some(focus) = restored_focus.as_ref()
                                                        {
                                                            focus.focus(window, cx);
                                                        }
                                                    },
                                                ))
                                                .child(self.ui_label("Clear", "クリア")),
                                        )
                                    }),
                            )
                            .popup_motion(PopupSide::Bottom)
                    },
                );
                let has_date_editor = date_editor.is_some();
                let display = if column_index == 0 {
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(icon("file-text", 12.0, p::muted()))
                        .child(div().min_w_0().flex_1().truncate().child(
                            knowledge_view::resolve_row_title(
                                &row,
                                Some(&column.property_id),
                                &properties,
                            ),
                        ))
                        .into_any_element()
                } else {
                    self.cbase_cell_display(column.property_type, value)
                };
                div()
                    .id(SharedString::from(format!(
                        "cbase-cell-{}-{row_index}-{column_index}",
                        stable_text_hash(&cell_resource.relative_path)
                    )))
                    .w(px(width))
                    .min_h(px(row_height))
                    .py(px(5.0))
                    .flex_none()
                    .when(column_index + 1 == columns.len(), |cell| {
                        cell.flex_1().min_w(px(width))
                    })
                    .relative()
                    .flex()
                    .items_center()
                    .px(px(9.0))
                    .border_b_1()
                    .border_color(if is_focused {
                        p::blue()
                    } else {
                        p::card_border()
                    })
                    .bg(if is_focused {
                        p::alpha(0x299ad6, 0.08)
                    } else {
                        p::card_bg()
                    })
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .when(column_index == 0, |cell| {
                        cell.font_weight(gpui::FontWeight::MEDIUM)
                    })
                    .when(column_index > 0 && !has_input, |cell| {
                        cell.hover(|style| {
                            style.outline(gpui::Outline {
                                color: p::card_border().into(),
                                width: px(1.0),
                                offset: px(-1.0),
                            })
                        })
                    })
                    .when(!has_input, |cell| {
                        cell.on_click(cx.surface_listener(move |shell, _event, window, cx| {
                            shell.select_cbase_cell(cell_resource.clone(), position, window, cx)
                        }))
                    })
                    .when_some(select_editor, |cell, select| {
                        cell.px(px(4.0)).child(div().w_full().child(select))
                    })
                    .when_some(date_editor, |cell, date| cell.px(px(4.0)).child(date))
                    .when_some(
                        (!has_select_editor && !has_date_editor)
                            .then_some(input)
                            .flatten(),
                        |cell, input| {
                            cell.track_focus(&input.read(cx).focus_handle())
                                .focus(p::focus_ring_style)
                                .px(px(4.0))
                                .child(div().w_full().child(input))
                        },
                    )
                    .when(!has_input, |cell| cell.child(display))
            }))
            .into_any_element()
    }

    pub(in crate::shell) fn cbase_file_content(
        &self,
        path: &str,
        detail: &str,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let session = self.knowledge_views.sessions.get(resource)?;
        if let Some(error) = session.query.parse_error.clone() {
            return Some(
                self.resource_empty_state(
                    self.ui_label(
                        "Invalid .cbase file",
                        ".cbase ファイルの形式が正しくありません",
                    ),
                    path,
                    &error,
                )
                .into_any_element(),
            );
        }
        if session.query.loading && session.query.document.is_none() {
            return Some(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(self.ui_label("Loading…", "読み込み中…"))
                    .into_any_element(),
            );
        }
        if let Some(error) = session.query.load_error.clone() {
            return Some(
                self.resource_empty_state(
                    self.ui_label(
                        "Failed to load .cbase",
                        ".cbase ファイルを読み込めませんでした",
                    ),
                    path,
                    &error,
                )
                .into_any_element(),
            );
        }
        let document = session.query.document.as_ref()?;
        let definition = document.definition.as_ref()?;
        let active_view = definition
            .views
            .iter()
            .find(|view| Some(view.id.as_str()) == session.query.active_view_id.as_deref())
            .or_else(|| definition.views.first())?;
        let view_result = document
            .views
            .iter()
            .find(|result| result.view.id == active_view.id)
            .or_else(|| document.views.first())?;
        let resolved_columns = cbase_session_columns(session, active_view, &document.properties);
        let columns = Arc::new(resolved_columns);
        let properties = Arc::new(document.properties.clone());
        let rows = Arc::new(cbase_session_rows(session));
        let row_count = rows.len();
        let row_height = active_view
            .table
            .as_ref()
            .and_then(|table| table.row_height)
            .unwrap_or(36.0)
            .clamp(
                knowledge_view::MIN_ROW_HEIGHT,
                knowledge_view::MAX_ROW_HEIGHT,
            ) as f32;
        let total_width = columns
            .iter()
            .map(|column| column.width.unwrap_or(knowledge_view::DEFAULT_COLUMN_WIDTH))
            .sum::<f64>() as f32;
        let list_state = {
            let mut states = self.knowledge_views.list_states.borrow_mut();
            let state = states
                .entry(resource.clone())
                .or_insert_with(|| ListState::new(row_count, ListAlignment::Top, px(row_height)));
            if state.item_count() != row_count {
                state.reset(row_count);
            }
            state.clone()
        };
        let focus = session.focus.clone();
        let can_persist = !document.is_query_language
            && !session.persist_in_flight
            && matches!(resource.scope, backend_protocol::WorkspaceScope::Project(_))
            && !resource.is_external()
            && resource.workspace_root.is_none();
        let can_adjust = !session.persist_in_flight;
        let loading_more = session.query.loading_more;
        let has_more = view_result.has_more;
        let total_count = view_result.total_count.max(0) as usize;
        let defined_filter_count = definition.filters.as_ref().map_or(0, Vec::len);
        let view_filter_count = active_view.filters.as_ref().map_or(0, Vec::len);
        let active_sort = if document.is_query_language
            || !matches!(resource.scope, backend_protocol::WorkspaceScope::Project(_))
            || resource.is_external()
        {
            session.local_sort.clone()
        } else {
            active_view
                .sort
                .as_deref()
                .and_then(|sort| sort.first())
                .cloned()
        };
        let columns_menu_open = session.columns_menu_open;
        let filter_property_menu_open = session.filter_property_menu_open;
        let filter_operator_menu_open = session.filter_operator_menu_open;
        let filter_property_id = session.filter_property_id.clone();
        let filter_operator = session.filter_operator;
        let filter_value_input = session.filter_value_input.clone();
        let all_columns = document
            .properties
            .iter()
            .map(|(id, property)| {
                (
                    id.clone(),
                    property
                        .label
                        .clone()
                        .unwrap_or_else(|| property.key.clone()),
                    property.property_type,
                )
            })
            .collect::<Vec<_>>();
        let visible_column_ids = columns
            .iter()
            .map(|column| column.property_id.as_str())
            .collect::<HashSet<_>>();
        let selected_filter_property = filter_property_id.as_ref().and_then(|id| {
            all_columns
                .iter()
                .position(|(candidate, _, _)| candidate == id)
        });
        let selected_filter_type = selected_filter_property
            .and_then(|index| all_columns.get(index))
            .map(|(_, _, property_type)| *property_type);
        let filter_operators = cbase_filter_operators(selected_filter_type);
        let selected_filter_operator = filter_operators
            .iter()
            .position(|operator| *operator == filter_operator);
        let filter_needs_value = !matches!(
            filter_operator,
            backend_protocol::FilterOperator::IsEmpty
                | backend_protocol::FilterOperator::IsNotEmpty
        );
        let view_filters = active_view.filters.clone().unwrap_or_default();
        let key_resource = resource.clone();
        let note_resource = resource.clone();
        let columns_resource = resource.clone();
        let more_resource = resource.clone();
        let table_render_context = CbaseTableRenderContext {
            resource: resource.clone(),
            columns: columns.clone(),
            properties: properties.clone(),
            row_height,
        };
        let list_shell = cx.weak_entity();
        let path_hash = stable_text_hash(&resource.relative_path);
        let property_toggle_shell = cx.weak_entity();
        let property_select_shell = cx.weak_entity();
        let property_resource = resource.clone();
        let property_select_resource = resource.clone();
        let property_choices = all_columns.clone();
        let property_options = all_columns
            .iter()
            .map(|(_, label, _)| SharedString::from(label.clone()))
            .collect::<Vec<_>>();
        let property_select = Select::new(
            &self.surfaces,
            SharedString::from(format!("cbase-filter-property-{path_hash}")),
            property_options,
            selected_filter_property,
        )
        .placeholder(self.text(T::FileFilter))
        .open(filter_property_menu_open)
        .on_toggle(move |open, _window, cx| {
            let _ = property_toggle_shell.update(cx, |shell, cx| {
                if let Some(session) = shell.knowledge_views.sessions.get_mut(&property_resource) {
                    session.filter_property_menu_open = open;
                    cx.notify();
                }
            });
        })
        .on_select(move |index, _window, cx| {
            let Some((property_id, _, _)) = property_choices.get(index) else {
                return;
            };
            let _ = property_select_shell.update(cx, |shell, cx| {
                shell.set_cbase_filter_property(
                    property_select_resource.clone(),
                    property_id.clone(),
                    cx,
                )
            });
        });
        let mut sort_options = vec![SharedString::from(self.text(T::FileQueryOrder))];
        let mut sort_values = vec![None];
        for (id, label, kind) in &all_columns {
            for dir in [
                backend_protocol::SortDirection::Asc,
                backend_protocol::SortDirection::Desc,
            ] {
                let key = match (kind, dir) {
                    (
                        backend_protocol::CbasePropertyType::Date,
                        backend_protocol::SortDirection::Asc,
                    ) => T::FileSortOldNew,
                    (backend_protocol::CbasePropertyType::Date, _) => T::FileSortNewOld,
                    (_, backend_protocol::SortDirection::Asc) => T::FileSortAsc,
                    _ => T::FileSortDesc,
                };
                sort_options.push(format!("{label} · {}", self.text(key)).into());
                sort_values.push(Some(backend_protocol::CbaseSort {
                    by: id.clone(),
                    dir,
                }));
            }
        }
        let sort_selected = sort_values.iter().position(|sort| sort == &active_sort);
        let sort_toggle_shell = cx.weak_entity();
        let sort_select_shell = cx.weak_entity();
        let sort_resource = resource.clone();
        let sort_select_resource = resource.clone();
        let sort_select = Select::new(
            &self.surfaces,
            SharedString::from(format!("cbase-sort-{path_hash}")),
            sort_options,
            sort_selected,
        )
        .placeholder(self.text(T::FileSort))
        .open(session.sort_menu_open)
        .on_toggle(move |open, _window, cx| {
            let _ = sort_toggle_shell.update(cx, |shell, cx| {
                if let Some(session) = shell.knowledge_views.sessions.get_mut(&sort_resource) {
                    session.sort_menu_open = open;
                    cx.notify();
                }
            });
        })
        .on_select(move |index, _window, cx| {
            if let Some(sort) = sort_values.get(index).cloned() {
                let _ = sort_select_shell.update(cx, |shell, cx| {
                    shell.set_cbase_sort(sort_select_resource.clone(), sort, cx)
                });
            }
        });
        let value_toggle_shell = cx.weak_entity();
        let value_select_shell = cx.weak_entity();
        let value_toggle_resource = resource.clone();
        let value_select_resource = resource.clone();
        let boolean_select = Select::new(
            &self.surfaces,
            SharedString::from(format!("cbase-filter-boolean-{path_hash}")),
            vec![SharedString::from("true"), SharedString::from("false")],
            Some(usize::from(
                filter_value_input.read(cx).content() == "false",
            )),
        )
        .open(session.filter_value_menu_open)
        .on_toggle(move |open, _window, cx| {
            let _ = value_toggle_shell.update(cx, |shell, cx| {
                if let Some(session) = shell
                    .knowledge_views
                    .sessions
                    .get_mut(&value_toggle_resource)
                {
                    session.filter_value_menu_open = open;
                    cx.notify();
                }
            });
        })
        .on_select(move |index, _window, cx| {
            let _ = value_select_shell.update(cx, |shell, cx| {
                if let Some(session) = shell
                    .knowledge_views
                    .sessions
                    .get_mut(&value_select_resource)
                {
                    session.filter_value_menu_open = false;
                    session.filter_value_input.update(cx, |input, cx| {
                        input.set_content(if index == 0 { "true" } else { "false" }, cx)
                    });
                    cx.notify();
                }
            });
        });
        let operator_toggle_shell = cx.weak_entity();
        let operator_select_shell = cx.weak_entity();
        let operator_resource = resource.clone();
        let operator_select_resource = resource.clone();
        let operator_values = filter_operators.clone();
        let operator_select = Select::new(
            &self.surfaces,
            SharedString::from(format!("cbase-filter-operator-{path_hash}")),
            filter_operators
                .iter()
                .map(|operator| SharedString::from(cbase_filter_operator_label(*operator)))
                .collect::<Vec<SharedString>>(),
            selected_filter_operator,
        )
        .open(filter_operator_menu_open)
        .on_toggle(move |open, _window, cx| {
            let _ = operator_toggle_shell.update(cx, |shell, cx| {
                if let Some(session) = shell.knowledge_views.sessions.get_mut(&operator_resource) {
                    session.filter_operator_menu_open = open;
                    cx.notify();
                }
            });
        })
        .on_select(move |index, _window, cx| {
            let Some(operator) = operator_values.get(index).copied() else {
                return;
            };
            let _ = operator_select_shell.update(cx, |shell, cx| {
                shell.set_cbase_filter_operator(operator_select_resource.clone(), operator, cx)
            });
        });
        let defined_filter_summaries = definition
            .filters
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|filter| cbase_filter_summary(filter, &properties))
            .collect::<Vec<_>>();
        let view_filter_summaries = view_filters
            .iter()
            .map(|filter| cbase_filter_summary(filter, &properties))
            .collect::<Vec<_>>();
        let columns_menu = self.surfaces.render(
            format!("cbase-columns-{path_hash}"),
            (columns_menu_open).then_some(()),
            POPUP_DURATION,
            |()| {
                div()
                    .id("cbase-columns-menu")
                    .absolute()
                    .top(px(30.0))
                    .right_0()
                    .w(px(220.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::canvas())
                    .p(px(5.0))
                    .shadow_lg()
                    .child(super::super::render::ViewportHeightLimit {
                        inset: 0.0,
                        fraction: 0.7,
                        maximum: 560.0,
                        element: div()
                            .relative()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .id("cbase-columns-scroll")
                                    .min_h_0()
                                    .flex_1()
                                    .overflow_y_scroll()
                                    .track_scroll(&session.columns_scroll)
                                    .children(all_columns.iter().enumerate().map(
                                        |(index, (property_id, label, _))| {
                                            let visible =
                                                visible_column_ids.contains(property_id.as_str());
                                            let toggle_resource = resource.clone();
                                            let toggle_property = property_id.clone();
                                            div()
                                                .id(("cbase-column-option", index))
                                                .h(px(28.0))
                                                .flex()
                                                .items_center()
                                                .gap(px(7.0))
                                                .rounded(px(5.0))
                                                .px(px(7.0))
                                                .cursor_pointer()
                                                .text_size(px(11.5))
                                                .hover(|style| style.bg(p::hover()))
                                                .on_click(cx.surface_listener(
                                                    move |shell, _event, _window, cx| {
                                                        shell.toggle_cbase_column(
                                                            toggle_resource.clone(),
                                                            toggle_property.clone(),
                                                            cx,
                                                        )
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .size(px(14.0))
                                                        .rounded(px(3.0))
                                                        .border_1()
                                                        .border_color(if visible {
                                                            p::blue()
                                                        } else {
                                                            p::card_border()
                                                        })
                                                        .bg(if visible {
                                                            p::blue()
                                                        } else {
                                                            p::card_bg()
                                                        })
                                                        .when(visible, |box_element| {
                                                            box_element.child(icon(
                                                                "check",
                                                                10.0,
                                                                p::canvas(),
                                                            ))
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .flex_1()
                                                        .truncate()
                                                        .child(label.clone()),
                                                )
                                        },
                                    )),
                            )
                            .child(super::super::render::scroll_handle_scrollbar(
                                "cbase-columns-scrollbar",
                                session.columns_scroll.clone(),
                            )),
                    })
                    .popup_motion(PopupSide::Bottom)
            },
        );
        Some(
            div()
                .size_full()
                .relative()
                .flex()
                .flex_col()
                .font(p::workspace_font())
                .track_focus(&focus)
                .on_key_down(cx.surface_listener(move |shell, event, window, cx| {
                    shell.handle_cbase_key_down(key_resource.clone(), event, window, cx)
                }))
                .child(
                    div()
                        .h(px(38.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .border_b_1()
                        .border_color(p::card_border())
                        .child(icon("list", 14.0, p::muted()))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(11.5))
                                .child(path.to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(p::muted())
                                .child(if self.locale() == Locale::Ja {
                                    format!("{detail} · {} 件", total_count)
                                } else {
                                    format!("{detail} · {} results", total_count)
                                }),
                        ),
                )
                .child(
                    div()
                        .h(px(38.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .px(px(10.0))
                        .border_b_1()
                        .border_color(p::card_border())
                        .child(
                            div().min_w_0().flex().items_center().gap(px(2.0)).children(
                                definition.views.iter().enumerate().map(|(index, view)| {
                                    let selected = view.id == active_view.id;
                                    let view_id = view.id.clone();
                                    let view_resource = resource.clone();
                                    div()
                                        .id(("cbase-view", index))
                                        .h(px(26.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .rounded(px(5.0))
                                        .px(px(8.0))
                                        .cursor_pointer()
                                        .text_size(px(11.5))
                                        .text_color(if selected { p::text() } else { p::muted() })
                                        .when(selected, |tab| tab.bg(p::hover()))
                                        .hover(|style| style.bg(p::hover()).text_color(p::text()))
                                        .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                                            shell.select_cbase_view(
                                                view_resource.clone(),
                                                view_id.clone(),
                                                cx,
                                            )
                                        }))
                                        .child(icon("list", 12.0, p::muted()))
                                        .child(view.name.clone())
                                }),
                            ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(p::muted())
                                        .child(match (self.locale(), row_count < total_count) {
                                            (Locale::Ja, true) => format!("{total_count} 件中 {row_count} 件を表示"),
                                            (Locale::Ja, false) => format!("{total_count} 件"),
                                            (Locale::En, true) => format!("{row_count} shown · {total_count} matches"),
                                            (Locale::En, false) => format!("{total_count} results"),
                                        }),
                                )
                                .when(defined_filter_count + view_filter_count > 0, |toolbar| {
                                    toolbar.child(
                                        div()
                                            .rounded_full()
                                            .bg(p::primary_alpha(0.1))
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .text_size(px(10.0))
                                            .text_color(p::blue())
                                            .child(if self.locale() == Locale::Ja {
                                                format!("フィルター {} 件", defined_filter_count + view_filter_count)
                                            } else {
                                                format!("{} filters", defined_filter_count + view_filter_count)
                                            }),
                                    )
                                })
                                .child(div().flex().items_center().gap(px(5.0)).text_size(px(11.0)).child(self.text(T::FileSort)).child(div().w(px(180.0)).child(sort_select)))
                                .when(can_persist, |toolbar| {
                                    let filter_resource = resource.clone();
                                    toolbar.child(div().id("cbase-filter-toggle").px(px(8.0)).py(px(5.0)).rounded(px(5.0)).cursor_pointer().hover(|style| style.bg(p::hover()))
                                        .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                                            if let Some(session) = shell.knowledge_views.sessions.get_mut(&filter_resource) { session.filter_menu_open = !session.filter_menu_open; cx.notify(); }
                                        })).child(format!("{} ({})", self.text(T::FileFilter), defined_filter_count + view_filter_count)))
                                })
                                .child(
                                    div()
                                        .relative()
                                        .child(
                                            div()
                                                .id("cbase-columns")
                                                .h(px(26.0))
                                                .flex()
                                                .items_center()
                                                .gap(px(5.0))
                                                .rounded(px(5.0))
                                                .px(px(8.0))
                                                .cursor_pointer()
                                                .text_size(px(11.0))
                                                .text_color(p::muted())
                                                .hover(|style| {
                                                    style.bg(p::hover()).text_color(p::text())
                                                })
                                                .on_click(cx.surface_listener(
                                                    move |shell, _event, _window, cx| {
                                                        shell.toggle_cbase_columns_menu(
                                                            columns_resource.clone(),
                                                            !columns_menu_open,
                                                            cx,
                                                        )
                                                    },
                                                ))
                                                .child(icon("sliders-horizontal", 12.0, p::muted()))
                                                .child(self.text(T::FileProperties)),
                                        )
                                        .children(
                                            columns_menu
                                        ),
                                )
                                .child(
                                    div()
                                        .id("cbase-new-note")
                                        .h(px(26.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .rounded(px(5.0))
                                        .px(px(8.0))
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .text_color(p::muted())
                                        .hover(|style| style.bg(p::hover()).text_color(p::text()))
                                        .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                                            shell.create_cbase_note(note_resource.clone(), cx)
                                        }))
                                        .child(icon("plus", 12.0, p::muted()))
                                        .child(self.ui_label("New", "新規")),
                                ),
                        ),
                )
                .when(defined_filter_count + view_filter_count > 0, |viewer| {
                    viewer.child(
                        div()
                            .min_h(px(34.0))
                            .flex_none()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(5.0))
                            .px(px(10.0))
                            .py(px(5.0))
                            .border_b_1()
                            .border_color(p::card_border())
                            .children(defined_filter_summaries.iter().enumerate().map(
                                |(index, summary)| {
                                    div()
                                        .id(("cbase-defined-filter", index))
                                        .rounded_full()
                                        .bg(p::hover())
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .text_size(px(10.5))
                                        .text_color(p::muted())
                                        .child(if self.locale() == Locale::Ja {
                                            format!("{summary} · 基本設定")
                                        } else {
                                            format!("{summary} · base")
                                        })
                                },
                            ))
                            .children(view_filter_summaries.iter().enumerate().map(
                                |(index, summary)| {
                                    let remove_resource = resource.clone();
                                    div()
                                        .id(("cbase-view-filter", index))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .rounded_full()
                                        .bg(p::primary_alpha(0.08))
                                        .pl(px(8.0))
                                        .pr(px(4.0))
                                        .py(px(3.0))
                                        .text_size(px(10.5))
                                        .text_color(p::muted())
                                        .child(summary.clone())
                                        .when(can_persist, |chip| {
                                            chip.child(
                                                div()
                                                    .id(("cbase-remove-filter", index))
                                                    .size(px(16.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded_full()
                                                    .cursor_pointer()
                                                    .hover(|style| style.bg(p::hover()))
                                                    .on_click(cx.surface_listener(
                                                        move |shell,
                                                              _event,
                                                              _window,
                                                              cx| {
                                                            shell.remove_cbase_filter(
                                                                remove_resource.clone(),
                                                                index,
                                                                cx,
                                                            )
                                                        },
                                                    ))
                                                    .child(icon("x", 10.0, p::muted())),
                                            )
                                        })
                                },
                            )),
                    )
                })
                .when(can_persist && defined_filter_count + view_filter_count > 0, |viewer| {
                    let add_resource = resource.clone(); viewer.child(div().id("cbase-filter-add-chip").px(px(10.0)).py(px(5.0)).text_size(px(11.0)).cursor_pointer()
                        .on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                            if let Some(session) = shell.knowledge_views.sessions.get_mut(&add_resource) { session.filter_menu_open = true; cx.notify(); }
                        })).child(format!("+ {}", self.text(T::FileAddFilter))))
                })
                .child(
                    div()
                        .id(SharedString::from(format!("cbase-scroll-{path_hash}")))
                        .flex_1()
                        .min_h_0()
                        .when(session.editor.is_none(), |table| table.horizontal_scroll())
                        .when(session.editor.is_some(), |table| table.overflow_hidden())
                        .track_scroll(&session.horizontal_scroll)
                        .child(
                            div()
                                .w(px(total_width.max(1.0)))
                                .min_w_full()
                                .h_full()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .h(px(36.0))
                                        .flex_none()
                                        .flex()
                                        .bg(p::hover())
                                        .children(columns.iter().enumerate().map(
                                            |(column_index, column)| {
                                                let width = column
                                                    .width
                                                    .unwrap_or(knowledge_view::DEFAULT_COLUMN_WIDTH)
                                                    as f32;
                                                let sort_resource = resource.clone();
                                                let sort_property = column.property_id.clone();
                                                let resize_resource = resource.clone();
                                                let resize_property = column.property_id.clone();
                                                let sorted = active_sort
                                                    .as_ref()
                                                    .filter(|sort| sort.by == column.property_id)
                                                    .map(|sort| sort.dir);
                                                div()
                                                    .id(("cbase-column", column_index))
                                                    .w(px(width))
                                                    .h_full()
                                                    .flex_none()
                                                    .when(column_index + 1 == columns.len(), |header| header.flex_1().min_w(px(width)))
                                                    .relative()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.0))
                                                    .px(px(9.0))
                                                    .border_b_1()
                                                    .border_color(p::card_border())
                                                    .cursor_pointer()
                                                    .text_size(px(10.5))
                                                    .text_color(p::muted())
                                                    .hover(|style| {
                                                        style.text_color(p::text())
                                                    })
                                                    .when(can_adjust, |header| {
                                                        header.on_click(cx.surface_listener(
                                                            move |shell, _event, _window, cx| {
                                                                shell.cycle_cbase_sort(
                                                                    sort_resource.clone(),
                                                                    sort_property.clone(),
                                                                    cx,
                                                                )
                                                            },
                                                        ))
                                                    })
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .flex_1()
                                                            .truncate()
                                                            .child(column.label.clone()),
                                                    )
                                                    .when_some(sorted, |header, direction| {
                                                        header.child(icon(
                                                            if direction
                                                                == backend_protocol::SortDirection::Asc
                                                            {
                                                                "chevron-up"
                                                            } else {
                                                                "chevron-down"
                                                            },
                                                            11.0,
                                                            p::blue(),
                                                        ))
                                                    })
                                                    .when(
                                                        can_adjust
                                                            && column_index + 1 < columns.len(),
                                                        |header| {
                                                        header.child(
                                                            div()
                                                                .id((
                                                                    "cbase-column-resize",
                                                                    column_index,
                                                                ))
                                                                .absolute()
                                                                .right(px(-2.0))
                                                                .top_0()
                                                                .bottom_0()
                                                                .w(px(5.0))
                                                                .cursor(CursorStyle::ResizeColumn)
                                                                .on_mouse_down(
                                                                    MouseButton::Left,
                                                                    cx.surface_listener(
                                                                        move |shell,
                                                                              event: &MouseDownEvent,
                                                                              _window,
                                                                              cx| {
                                                                            cx.stop_propagation();
                                                                            shell.resize_drag = Some(
                                                                                ResizeDrag::CbaseColumn {
                                                                                    resource: resize_resource.clone(),
                                                                                    property_id: resize_property.clone(),
                                                                                    start_x: f32::from(event.position.x),
                                                                                    start_width: f64::from(width),
                                                                                },
                                                                            );
                                                                        },
                                                                    ),
                                                                ),
                                                        )
                                                    },
                                                    )
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h_0()
                                        .when(row_count == 0, |body| {
                                            body.flex()
                                                .items_center()
                                                .justify_center()
                                                .text_size(px(12.0))
                                                .text_color(p::muted())
                                                .child(self.ui_label("No matching files", "一致するファイルはありません"))
                                        })
                                        .when(row_count > 0, |body| body.child(
                                            list(list_state.clone(), move |row_index, _window, cx| {
                                            let row = rows[row_index].clone();
                                            let render_context = table_render_context.clone();
                                            list_shell.update(cx, |shell, cx| {
                                                shell.cbase_table_row(
                                                    render_context,
                                                    row_index,
                                                    row,
                                                    cx,
                                                )
                                            }).unwrap_or_else(|_| div().into_any_element())
                                            })
                                            .size_full(),
                                        ))
                                        .when(session.editor.is_none(), |body| body.child(
                                            super::super::render::list_scrollbar("cbase-scrollbar", list_state).follow_horizontal_scroll(&session.horizontal_scroll))),
                                ),
                        ),
                )
                .when(has_more, |viewer| {
                    viewer.child(
                        div()
                            .h(px(34.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .border_t_1()
                            .border_color(p::card_border())
                            .child(
                                div()
                                    .id("cbase-load-more")
                                    .rounded(px(5.0))
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .cursor_pointer()
                                    .text_size(px(10.5))
                                    .text_color(p::blue())
                                    .hover(|style| style.bg(p::hover()))
                                    .on_click(cx.surface_listener(
                                        move |shell, _event, _window, cx| {
                                            shell.load_more_cbase(more_resource.clone(), cx)
                                        },
                                    ))
                                    .child(if loading_more {
                                        self.ui_label("Loading…", "読み込み中…")
                                    } else {
                                        self.ui_label("Load 250 more", "さらに 250 件を読み込む")
                                    }),
                            ),
                    )
                })
                .when(can_persist && session.filter_menu_open, |viewer| {
                    let add_resource = resource.clone();
                    viewer.child(
                        div()
                            .absolute().top(px(78.0)).right(px(10.0)).occlude().rounded(px(6.0)).bg(p::canvas()).shadow_lg()
                            .h(px(44.0))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .px(px(10.0))
                            .border_b_1()
                            .border_color(p::card_border())
                            .child(div().w(px(150.0)).child(property_select))
                            .child(div().w(px(150.0)).child(operator_select))
                            .when(filter_needs_value, |row| {
                                if selected_filter_type == Some(backend_protocol::CbasePropertyType::Checkbox) { row.child(div().w(px(100.0)).child(boolean_select)) }
                                else { row.child(div().w(px(170.0)).child(text_field(filter_value_input, cx))) }
                            })
                            .child(
                                div()
                                    .id("cbase-add-filter")
                                    .h(px(26.0))
                                    .flex()
                                    .items_center()
                                    .rounded(px(5.0))
                                    .bg(p::primary_alpha(0.1))
                                    .px(px(9.0))
                                    .cursor_pointer()
                                    .text_size(px(11.0))
                                    .text_color(p::blue())
                                    .hover(|style| style.bg(p::primary_alpha(0.15)))
                                    .on_click(cx.surface_listener(
                                        move |shell, _event, _window, cx| {
                                            shell.add_cbase_filter(add_resource.clone(), cx)
                                        },
                                    ))
                                    .child(self.text(T::FileAddFilter)),
                            )
                            .child({ let cancel_resource = resource.clone(); div().id("cbase-filter-cancel").px(px(8.0)).cursor_pointer().on_click(cx.surface_listener(move |shell, _event, _window, cx| {
                                if let Some(session) = shell.knowledge_views.sessions.get_mut(&cancel_resource) { session.filter_menu_open = false; cx.notify(); }
                            })).child(icon("x", 12.0, p::muted())) }),
                    )
                })
                .into_any_element(),
        )
    }
}
