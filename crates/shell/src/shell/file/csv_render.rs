use super::super::*;

impl ChroShell {
    pub(super) fn file_csv_toolbar_button(
        &self,
        id: &'static str,
        label: &'static str,
        resource: FileResourceKey,
        mutation: FileCsvMutation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let element_id = SharedString::from(format!(
            "{id}-{}",
            stable_text_hash(&resource.relative_path)
        ));
        div()
            .id(element_id)
            .h(px(24.0))
            .px(px(7.0))
            .flex()
            .items_center()
            .rounded(px(4.0))
            .cursor_pointer()
            .text_size(px(10.5))
            .text_color(p::muted())
            .hover(|style| style.bg(p::hover()).text_color(p::text()))
            .on_click(cx.listener(move |shell, _event, _window, cx| {
                shell.mutate_file_csv_grid(resource.clone(), mutation, cx)
            }))
            .child(label)
            .into_any_element()
    }

    pub(super) fn file_csv_grid_row(
        &self,
        resource: FileResourceKey,
        row_index: usize,
        values: Vec<String>,
        active: (usize, usize),
        anchor: (usize, usize),
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let min_row = active.0.min(anchor.0);
        let max_row = active.0.max(anchor.0);
        let min_column = active.1.min(anchor.1);
        let max_column = active.1.max(anchor.1);
        div()
            .h(px(32.0))
            .min_w_full()
            .flex()
            .child(
                div()
                    .w(px(48.0))
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_b_1()
                    .border_r_1()
                    .border_color(p::card_border())
                    .bg(if row_index == 0 {
                        p::hover()
                    } else {
                        p::card_bg()
                    })
                    .text_size(px(10.0))
                    .text_color(p::muted())
                    .child((row_index + 1).to_string()),
            )
            .children(values.into_iter().enumerate().map(|(column, value)| {
                let selected = row_index >= min_row
                    && row_index <= max_row
                    && column >= min_column
                    && column <= max_column;
                let focused = active == (row_index, column);
                let cell_resource = resource.clone();
                div()
                    .id(SharedString::from(format!(
                        "csv-cell-{}-{row_index}-{column}",
                        stable_text_hash(&cell_resource.relative_path)
                    )))
                    .w(px(168.0))
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .px(px(9.0))
                    .border_b_1()
                    .border_r_1()
                    .border_color(if focused { p::blue() } else { p::card_border() })
                    .bg(if selected {
                        p::alpha(0x299ad6, if focused { 0.2 } else { 0.1 })
                    } else if row_index == 0 {
                        p::hover()
                    } else {
                        p::card_bg()
                    })
                    .cursor_pointer()
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(if row_index == 0 {
                        p::text()
                    } else {
                        p::muted()
                    })
                    .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                        shell.select_file_csv_cell(
                            cell_resource.clone(),
                            row_index,
                            column,
                            event.modifiers().shift,
                            window,
                            cx,
                        )
                    }))
                    .child(value)
            }))
            .into_any_element()
    }

    pub(in crate::shell) fn file_csv_editor_content(
        &self,
        path: &str,
        detail: &str,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let kind = editor_view::detect_document_kind(path, false);
        if let Some(view) = self.file_codemirror_content(
            resource,
            path,
            kind,
            self.file_document_size(resource, cx),
            cx,
        ) {
            return Some(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(view)
                    .into_any_element(),
            );
        }
        let editor = self.file_editor_sessions.get(resource)?;
        let csv = self.file_views.csv_editors.get(resource)?;
        let rows = Arc::new(csv.grid.rows.clone());
        let row_count = rows.len();
        let column_count = csv.grid.column_count;
        let active = csv.active;
        let anchor = csv.anchor;
        let input = csv.cell_input.clone();
        let focus = csv.focus.clone();
        let (dirty, saving) = {
            let document = editor.doc();
            (document.buffer.is_dirty(), document.is_writing())
        };
        let status = if saving {
            self.text(T::SavingButton)
        } else if dirty {
            self.ui_label("Edited", "未保存")
        } else {
            self.text(T::SavedButton)
        };
        let list_state = {
            let mut states = self.file_views.csv_list_states.borrow_mut();
            let state = states
                .entry(resource.clone())
                .or_insert_with(|| ListState::new(row_count, ListAlignment::Top, px(32.0)));
            if state.item_count() != row_count {
                state.reset(row_count);
            }
            state.clone()
        };
        let total_width = 48.0 + column_count as f32 * 168.0;
        let list_shell = cx.weak_entity();
        let list_resource = resource.clone();
        let key_resource = resource.clone();
        let save_resource = resource.clone();
        let add_row_resource = resource.clone();
        let add_column_resource = resource.clone();
        let delete_row_resource = resource.clone();
        let delete_column_resource = resource.clone();
        let coordinate = format!("{}{}", csv_column_label(active.1), active.0 + 1);
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .font(p::workspace_font())
                .track_focus(&focus)
                .on_key_down(cx.listener(move |shell, event, window, cx| {
                    shell.handle_file_csv_key_down(key_resource.clone(), event, window, cx)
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
                                .text_color(if dirty { p::warning() } else { p::muted() })
                                .child(format!("{detail} · {status}")),
                        )
                        .when(dirty && !saving, |bar| {
                            bar.child(
                                div()
                                    .id("file-csv-save-now")
                                    .px(px(7.0))
                                    .py(px(4.0))
                                    .rounded(px(4.0))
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
                )
                .child(
                    div()
                        .h(px(38.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(10.0))
                        .border_b_1()
                        .border_color(p::card_border())
                        .child(
                            div()
                                .w(px(48.0))
                                .text_size(px(10.5))
                                .text_color(p::blue())
                                .child(coordinate),
                        )
                        .child(div().w(px(280.0)).child(text_field(input, cx)))
                        .child(div().flex_1())
                        .children([
                            self.file_csv_toolbar_button(
                                "csv-add-row",
                                self.ui_label("+ Row", "+ 行"),
                                add_row_resource,
                                FileCsvMutation::AddRow,
                                cx,
                            ),
                            self.file_csv_toolbar_button(
                                "csv-add-column",
                                self.ui_label("+ Column", "+ 列"),
                                add_column_resource,
                                FileCsvMutation::AddColumn,
                                cx,
                            ),
                            self.file_csv_toolbar_button(
                                "csv-delete-row",
                                self.text(T::FileCsvDeleteRow),
                                delete_row_resource,
                                FileCsvMutation::DeleteRow,
                                cx,
                            ),
                            self.file_csv_toolbar_button(
                                "csv-delete-column",
                                self.text(T::FileCsvDeleteColumn),
                                delete_column_resource,
                                FileCsvMutation::DeleteColumn,
                                cx,
                            ),
                        ]),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "csv-grid-scroll-{}",
                            stable_text_hash(&resource.relative_path)
                        )))
                        .flex_1()
                        .min_h_0()
                        .horizontal_scroll()
                        .track_scroll(&csv.horizontal_scroll)
                        .child(
                            div()
                                .w(px(total_width))
                                .h_full()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .h(px(32.0))
                                        .flex_none()
                                        .flex()
                                        .bg(p::hover())
                                        .child(div().w(px(48.0)).flex_none())
                                        .children((0..column_count).map(|column| {
                                            div()
                                                .w(px(168.0))
                                                .h_full()
                                                .flex_none()
                                                .flex()
                                                .items_center()
                                                .px(px(9.0))
                                                .border_b_1()
                                                .border_r_1()
                                                .border_color(p::card_border())
                                                .text_size(px(11.0))
                                                .text_color(p::muted())
                                                .child(csv_column_label(column))
                                        })),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .flex_1()
                                        .min_h_0()
                                        .child(
                                            list(
                                                list_state.clone(),
                                                move |row_index, _window, cx| {
                                                    let values = rows[row_index].clone();
                                                    let resource = list_resource.clone();
                                                    list_shell
                                                        .update(cx, |shell, cx| {
                                                            shell.file_csv_grid_row(
                                                                resource, row_index, values,
                                                                active, anchor, cx,
                                                            )
                                                        })
                                                        .unwrap_or_else(|_| {
                                                            div().into_any_element()
                                                        })
                                                },
                                            )
                                            .size_full(),
                                        )
                                        .child(
                                            super::super::render::list_scrollbar(
                                                "csv-scrollbar",
                                                list_state,
                                            )
                                            .follow_horizontal_scroll(&csv.horizontal_scroll),
                                        ),
                                ),
                        ),
                )
                .child(
                    div()
                        .h(px(28.0))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .px(px(12.0))
                        .border_t_1()
                        .border_color(p::card_border())
                        .text_size(px(10.0))
                        .text_color(p::muted())
                        .child(if self.locale() == Locale::Ja {
                            format!("{row_count} 行")
                        } else {
                            format!("{row_count} rows")
                        })
                        .child(if self.locale() == Locale::Ja {
                            format!("{column_count} 列")
                        } else {
                            format!("{column_count} columns")
                        })
                        .child(if self.locale() == Locale::Ja {
                            format!(
                                "矢印キーで移動 · Enter で編集 · {} でコピー · {} で貼り付け",
                                secondary_shortcut("C"),
                                secondary_shortcut("V")
                            )
                        } else {
                            format!(
                                "Arrow keys navigate · Enter edits · {}/{} clipboard",
                                secondary_shortcut("C"),
                                secondary_shortcut("V")
                            )
                        }),
                )
                .into_any_element(),
        )
    }
}

impl ChroShell {
    /// Shared table surface for CSV/TSV resources and binary Excel workbooks.
    fn read_only_table(
        &self,
        rows: Arc<Vec<Vec<String>>>,
        resource: &FileResourceKey,
    ) -> AnyElement {
        let count = rows.len();
        let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
        let state = {
            let mut states = self.file_views.csv_list_states.borrow_mut();
            let state = states
                .entry(resource.clone())
                .or_insert_with(|| ListState::new(count, ListAlignment::Top, px(32.0)));
            if state.item_count() != count {
                state.reset(count);
            }
            state.clone()
        };
        div()
            .id(SharedString::from(format!(
                "readonly-table-{}",
                stable_text_hash(&resource.relative_path)
            )))
            .size_full()
            .horizontal_scroll()
            .child(
                list(state, move |row, _, _| {
                    div()
                        .h(px(32.0))
                        .w(px(48.0 + columns as f32 * 168.0))
                        .flex()
                        .child(
                            div()
                                .w(px(48.0))
                                .flex_none()
                                .text_color(p::muted())
                                .child((row + 1).to_string()),
                        )
                        .children((0..columns).map(|column| {
                            div()
                                .w(px(168.0))
                                .h_full()
                                .flex_none()
                                .px(px(9.0))
                                .border_b_1()
                                .border_r_1()
                                .border_color(p::card_border())
                                .truncate()
                                .child(
                                    rows.get(row)
                                        .and_then(|r| r.get(column))
                                        .cloned()
                                        .unwrap_or_default(),
                                )
                        }))
                        .into_any_element()
                })
                .size_full(),
            )
            .into_any_element()
    }
    pub(in crate::shell) fn ensure_workbooks(&mut self, cx: &mut Context<Self>) {
        let resources = self
            .surface_tabs()
            .into_iter()
            .filter_map(|tab| match &tab.kind {
                TabKind::File { path, task_run_id } if editor_view::is_xlsx_path(path) => {
                    self.file_resource(path, *task_run_id)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        for resource in resources {
            if self.file_views.workbooks.contains_key(&resource)
                || !self.file_views.workbook_loading.insert(resource.clone())
            {
                continue;
            }
            let read = self
                .file_binary_path(&resource)
                .map(|path| self.host.asset(path));
            let ja = self.locale() == Locale::Ja;
            cx.spawn(async move |shell, cx| {
                let bytes = match read {
                    Some(read) => match read.await {
                        Ok(response) if (200..300).contains(&response.status) => Ok(response.body),
                        Ok(response) => Err(if ja {
                            format!("ブックの取得時の HTTP ステータス {}", response.status)
                        } else {
                            format!("Workbook HTTP status {}", response.status)
                        }),
                        Err(error) => Err(error.to_string()),
                    },
                    None => Err(if ja {
                        "ブックのパスが正しくありません"
                    } else {
                        "Workbook path is invalid"
                    }
                    .to_owned()),
                };
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        use calamine::Reader;
                        let bytes = bytes?;
                        if bytes.len() > 32 * 1024 * 1024 {
                            return Err(if ja {
                                "ブックが大きすぎます"
                            } else {
                                "Workbook is too large"
                            }
                            .into());
                        }
                        let mut workbook: calamine::Xlsx<_> =
                            calamine::Xlsx::new(std::io::Cursor::new(bytes))
                                .map_err(|e: calamine::XlsxError| e.to_string())?;
                        let names = workbook.sheet_names().to_vec();
                        let mut sheets = Vec::new();
                        for name in names {
                            let range =
                                workbook.worksheet_range(&name).map_err(|e| e.to_string())?;
                            if range.get_size().0.saturating_mul(range.get_size().1) > 200_000 {
                                return Err(if ja {
                                    "シートが大きすぎます"
                                } else {
                                    "Worksheet is too large"
                                }
                                .into());
                            }
                            sheets.push(WorkbookSheet {
                                name,
                                rows: Arc::new(
                                    range
                                        .rows()
                                        .map(|row| row.iter().map(ToString::to_string).collect())
                                        .collect(),
                                ),
                            });
                        }
                        Ok(sheets)
                    })
                    .await;
                let _ = shell.update(cx, |shell, cx| {
                    shell.file_views.workbook_loading.remove(&resource);
                    shell.file_views.workbooks.insert(resource, result);
                    cx.notify();
                });
            })
            .detach();
        }
    }
    pub(super) fn workbook_content(
        &self,
        resource: &FileResourceKey,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.file_views.workbooks.get(resource) {
            Some(Ok(sheets)) => {
                let index = self
                    .file_views
                    .workbook_sheets
                    .borrow()
                    .get(resource)
                    .copied()
                    .unwrap_or(0);
                let mut tabs = div()
                    .h(px(32.0))
                    .flex_none()
                    .flex()
                    .gap(px(8.0))
                    .px(px(12.0));
                for (i, sheet) in sheets.iter().enumerate() {
                    let resource = resource.clone();
                    tabs = tabs.child(
                        div()
                            .id(SharedString::from(format!("workbook-sheet-{i}")))
                            .cursor_pointer()
                            .px(px(6.0))
                            .bg(if i == index { p::hover() } else { p::card_bg() })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.file_views
                                    .workbook_sheets
                                    .borrow_mut()
                                    .insert(resource.clone(), i);
                                cx.notify();
                            }))
                            .child(sheet.name.clone()),
                    );
                }
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(tabs)
                    .when_some(sheets.get(index), |body, sheet| {
                        body.child(self.read_only_table(sheet.rows.clone(), resource))
                    })
                    .into_any_element()
            }
            Some(Err(error)) => div().p(px(16.0)).child(error.clone()).into_any_element(),
            None => div()
                .p(px(16.0))
                .child(crate::icons::spinner(18.0, p::muted()))
                .into_any_element(),
        }
    }
}
