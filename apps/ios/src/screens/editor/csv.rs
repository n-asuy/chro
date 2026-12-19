//! The spreadsheet editor of `.csv` / `.tsv` (csv-editor.tsx): a sticky header
//! row, tap a cell to select it, tap it again to edit; the More sheet adds and
//! deletes rows and columns. Edits save through the text document. The table
//! rules are the desktop's `editor_view::CsvGrid`.
use super::document::{Document, Phase};
use super::{editor_status, file_nav_bar};
use crate::screens::dock::Panels;
use crate::services::editor::extension;
use crate::shell::FileLocation;
use crate::theme::{TextStyle, TextStyled, ThemeExt, FAMILY};
use crate::ui::text_input::TextInput;
use crate::ui::{icon_button, sheet_header, sheet_menu, MenuItem};
use editor_view::CsvGrid;
use gpui::{
    div, font, prelude::*, px, rgb, AnyView, App, Context, Entity, FontWeight, Hsla, IntoElement,
    SharedString, TextRun, WeakEntity, Window,
};
use std::rc::Rc;

/// `\t` for `.tsv`, else `,`.
pub fn delimiter(path: &str) -> char {
    if extension(path) == "tsv" {
        '\t'
    } else {
        ','
    }
}

/// The selected cell; row 0 is the header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub row: usize,
    pub column: usize,
}

/// The table after committing `draft` into `cell`, or `None` when nothing changed.
pub fn commit(grid: &CsvGrid, cell: Cell, draft: &str) -> Option<String> {
    let mut updated = grid.clone();
    if updated.cell(cell.row, cell.column)? == draft {
        return None;
    }
    updated.set_cell(cell.row, cell.column, draft.to_owned());
    Some(updated.serialize())
}

const GRID_LINE: u32 = 0xDADDE3;

pub struct CsvScreen {
    panels: Rc<Panels>,
    location: FileLocation,
    document: Entity<Document>,
    cell: Cell,
    editing: Option<Entity<TextInput>>,
}

impl CsvScreen {
    pub fn new(panels: Rc<Panels>, location: FileLocation, cx: &mut Context<Self>) -> Self {
        let document = cx.new(|cx| Document::new(panels.clone(), location.clone(), cx));
        cx.observe(&document, |_, _, cx| cx.notify()).detach();
        Self {
            panels,
            location,
            document,
            cell: Cell { row: 1, column: 0 },
            editing: None,
        }
    }

    fn grid(&self, cx: &App) -> CsvGrid {
        CsvGrid::parse(
            &self.document.read(cx).text(),
            delimiter(&self.location.path),
        )
    }

    fn replace(&self, text: String, cx: &mut App) {
        self.document.update(cx, |document, cx| {
            let length = document.text().chars().count();
            document.edit(0..length, &text, cx);
        });
    }

    fn tap(&mut self, cell: Cell, window: &mut Window, cx: &mut Context<Self>) {
        if !self.document.read(cx).is_editable() {
            self.cell = cell;
            return cx.notify();
        }
        if self.editing.is_some() {
            self.commit(false, cx);
        }
        if self.cell == cell {
            let value = self
                .grid(cx)
                .cell(cell.row, cell.column)
                .unwrap_or("")
                .to_owned();
            let input = TextInput::build(cx, "");
            let this = cx.entity().downgrade();
            input.update(cx, |input, cx| {
                input.set_bare(true);
                input.set_content(value, cx);
                input.set_on_submit(move |_, _, cx| {
                    this.update(cx, |this, cx| this.commit(true, cx)).ok();
                });
            });
            let focus = input.read(cx).focus_handle();
            window.focus(&focus, cx);
            window.request_virtual_keyboard();
            cx.on_blur(&focus, window, |this, _, cx| this.commit(false, cx))
                .detach();
            self.editing = Some(input);
        } else {
            self.cell = cell;
        }
        cx.notify();
    }

    fn commit(&mut self, move_down: bool, cx: &mut Context<Self>) {
        let Some(input) = self.editing.take() else {
            return;
        };
        let draft = input.read(cx).content().to_owned();
        let grid = self.grid(cx);
        if let Some(text) = commit(&grid, self.cell, &draft) {
            self.replace(text, cx);
        }
        if move_down {
            self.cell.row = (self.cell.row + 1).min(grid.rows.len().saturating_sub(1).max(1));
        }
        cx.notify();
    }

    /// Applies a table change, keeps the selection inside it, and closes the sheet.
    fn operate(&mut self, change: impl FnOnce(&mut CsvGrid, Cell), cx: &mut Context<Self>) {
        let mut grid = self.grid(cx);
        change(&mut grid, self.cell);
        self.cell = Cell {
            row: self
                .cell
                .row
                .clamp(1, grid.rows.len().saturating_sub(1).max(1)),
            column: self.cell.column.min(grid.column_count.saturating_sub(1)),
        };
        self.replace(grid.serialize(), cx);
        self.panels.dismiss(cx);
    }

    /// Columns size to their text (12pt padding each side) and share out a wider screen.
    fn widths(&self, grid: &CsvGrid, window: &Window) -> Vec<f32> {
        let columns = grid.column_count.max(1);
        let share = (f32::from(window.viewport_size().width) / columns as f32).floor();
        (0..grid.column_count)
            .map(|column| {
                let widest = grid
                    .rows
                    .iter()
                    .enumerate()
                    .map(|(index, row)| {
                        let text = row.get(column).cloned().unwrap_or_default();
                        let mut face = font(FAMILY);
                        if index == 0 {
                            face.weight = FontWeight(500.);
                        }
                        let run = TextRun {
                            len: text.len(),
                            font: face,
                            color: gpui::black(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        f32::from(
                            window
                                .text_system()
                                .shape_line(text.into(), px(13.), &[run], None)
                                .width(),
                        )
                    })
                    .fold(0f32, f32::max);
                share.max((widest.ceil() + 24.).min(320.))
            })
            .collect()
    }
}

impl Render for CsvScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let this = cx.entity().downgrade();
        let more = icon_button("csv-more", "ellipsis", cx, move |_, _, cx| {
            if let Some(screen) = this.upgrade() {
                let view: AnyView = cx
                    .new(|_| CsvMenu {
                        screen: screen.downgrade(),
                    })
                    .into();
                let panels = screen.read(cx).panels.clone();
                panels.present(view, false, cx);
            }
        });
        let bar = file_nav_bar(
            &self.panels,
            &self.location.path,
            Some(more.into_any_element()),
            cx,
        );
        let document = self.document.read(cx);
        let body = match document.phase.clone() {
            Phase::Loading => editor_status("Loading file…", false, cx).into_any_element(),
            Phase::Failed(message) => editor_status(message, false, cx).into_any_element(),
            Phase::Ready => {
                let grid = self.grid(cx);
                let widths = self.widths(&grid, window);
                let line: Hsla = rgb(GRID_LINE).into();
                let mut soft = line;
                soft.a = 0.5;
                let active: Hsla = rgb(0x299AD6).into();
                let header =
                    div()
                        .flex()
                        .flex_row()
                        .children((0..grid.column_count).map(|column| {
                            div()
                                .flex_none()
                                .w(px(widths[column]))
                                .h(px(44.))
                                .px(px(12.))
                                .flex()
                                .items_center()
                                .bg(p.bg90)
                                .border_b_1()
                                .border_r_1()
                                .border_color(soft)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_style(TextStyle::new(13.).weight(500.))
                                .text_color(p.t300)
                                .child(
                                    grid.rows
                                        .first()
                                        .and_then(|r| r.get(column))
                                        .cloned()
                                        .unwrap_or_default(),
                                )
                        }));
                let mut rows = div().flex().flex_col();
                for row in 1..grid.rows.len().max(1) {
                    let mut cells = div().flex().flex_row();
                    for (column, width) in widths.iter().copied().enumerate() {
                        let cell = Cell { row, column };
                        let selected = self.cell == cell;
                        let content = match (&self.editing, selected) {
                            (Some(input), true) => input.clone().into_any_element(),
                            _ => div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(grid.cell(row, column).unwrap_or("").to_owned())
                                .into_any_element(),
                        };
                        cells = cells.child(
                            div()
                                .id(SharedString::from(format!("cell-{row}-{column}")))
                                .flex_none()
                                .w(px(width))
                                .h(px(40.))
                                .px(px(12.))
                                .flex()
                                .items_center()
                                .border_b_1()
                                .border_r_1()
                                .border_color(soft)
                                .when(selected, |c| c.border_2().border_color(active))
                                .text_style(TextStyle::new(13.))
                                .text_color(p.fg)
                                .child(content)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.tap(cell, window, cx)
                                })),
                        );
                    }
                    rows = rows.child(cells);
                }
                let data_rows = grid.rows.len().saturating_sub(1);
                let columns = grid.column_count;
                let footer = div()
                    .flex()
                    .flex_row()
                    .gap(px(16.))
                    .px(px(16.))
                    .h(px(40.))
                    .items_center()
                    .bg(p.bg90)
                    .border_t_1()
                    .border_color(line)
                    .text_style(TextStyle::new(12.5))
                    .text_color(p.t300)
                    .child(format!(
                        "{data_rows} {}",
                        if data_rows == 1 { "row" } else { "rows" }
                    ))
                    .child(format!(
                        "{columns} {}",
                        if columns == 1 { "column" } else { "columns" }
                    ))
                    .child(format!("R{}, C{}", self.cell.row, self.cell.column + 1));
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("csv-grid")
                            .flex_1()
                            .min_h_0()
                            .overflow_x_scroll()
                            .child(
                                div().h_full().flex().flex_col().child(header).child(
                                    div()
                                        .id("csv-rows")
                                        .flex_1()
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .child(rows),
                                ),
                            ),
                    )
                    .child(footer)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(bar)
            .child(body)
    }
}

/// The More sheet (csv-editor.tsx toolbar): `+ Row`, `+ Column`, and the deletes.
struct CsvMenu {
    screen: WeakEntity<CsvScreen>,
}

impl Render for CsvMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(screen) = self.screen.upgrade() else {
            return div();
        };
        let (editable, rows, columns, panels) = {
            let s = screen.read(cx);
            let grid = s.grid(cx);
            (
                s.document.read(cx).is_editable(),
                grid.rows.len(),
                grid.column_count,
                s.panels.clone(),
            )
        };
        let item = |id: &'static str,
                    glyph: &'static str,
                    title: &'static str,
                    enabled: bool,
                    change: fn(&mut CsvGrid, Cell)| {
            let screen = screen.clone();
            let row = MenuItem::new(id, title).icon(glyph);
            if enabled {
                row.on_click(move |_, _, cx| screen.update(cx, |s, cx| s.operate(change, cx)))
                    .into_any_element()
            } else {
                div().opacity(0.4).child(row).into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .child(sheet_header("", move |_, _, cx| panels.dismiss(cx), cx))
            .child(sheet_menu([
                item("csv-add-row", "plus", "+ Row", editable, |g, c| {
                    g.add_row(Some(c.row + 1))
                }),
                item("csv-add-column", "plus", "+ Column", editable, |g, c| {
                    g.add_column(Some(c.column + 1))
                }),
                item(
                    "csv-delete-row",
                    "trash-2",
                    "Row",
                    editable && rows > 2,
                    |g, c| {
                        g.delete_row(c.row);
                    },
                ),
                item(
                    "csv-delete-column",
                    "trash-2",
                    "Column",
                    editable && columns > 1,
                    |g, c| {
                        g.delete_column(c.column);
                    },
                ),
            ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committing_a_cell_rewrites_the_table_only_when_it_changed() {
        let grid = CsvGrid::parse("name,qty\napple,1\npear,2\n", delimiter("a.csv"));
        let cell = Cell { row: 2, column: 1 };
        assert_eq!(commit(&grid, cell, "2"), None);
        assert_eq!(
            commit(&grid, cell, "5").as_deref(),
            Some("name,qty\napple,1\npear,5\n")
        );
        assert_eq!(delimiter("x.TSV"), '\t');
    }
}
