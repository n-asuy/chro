//! A conversation table and the same rows in a tall, frozen-column sheet.
mod width;
use super::{Alignment, Arc, Extras, Inline, MarkdownStyle, Render as Markdown};
use crate::shell::Shell;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{
    elevation::control_fill, icon, long_press::long_press_target, sheet_bar::sheet_bar, sheet_menu,
    MenuItem,
};
use gpui::{
    canvas, div, fill, linear_color_stop, linear_gradient, point, prelude::*, px, size, AnyElement,
    App, Bounds, ClipboardItem, Context, Div, IntoElement, ScrollHandle, SharedString, Window,
};
use std::{cell::Cell, rc::Rc};
use width::{code_only, column_widths, ColumnMeasure, WidthLimits};

const HEADER: TextStyle = TextStyle::new(13.).weight(600.).line_height(1.4);
const BODY: TextStyle = TextStyle::new(14.).line_height(1.5);

#[derive(Default, Clone, Debug, PartialEq)]
pub struct Table {
    pub alignments: Vec<Alignment>,
    pub header: Vec<Inline>,
    pub rows: Vec<Vec<Inline>>,
    // Raw cell contents in row order, including the header.
    pub(super) source: Vec<String>,
}

impl Table {
    fn lines(&self) -> impl Iterator<Item = &Vec<Inline>> {
        std::iter::once(&self.header).chain(&self.rows)
    }

    pub(super) fn cells(&self) -> impl Iterator<Item = &Inline> {
        self.lines().flatten()
    }

    fn markdown(&self) -> String {
        let mut cells = self.source.iter();
        let mut lines = Vec::new();
        for (i, row) in self.lines().enumerate() {
            let values = row
                .iter()
                .map(|_| cells.next().map_or("", String::as_str))
                .collect::<Vec<_>>();
            lines.push(format!("| {} |", values.join(" | ")));
            if i == 0 {
                let rules = self
                    .alignments
                    .iter()
                    .map(|a| match a {
                        Alignment::None => "---",
                        Alignment::Left => ":---",
                        Alignment::Center => ":---:",
                        Alignment::Right => "---:",
                    })
                    .collect::<Vec<_>>();
                lines.push(format!("| {} |", rules.join(" | ")));
            }
        }
        lines.join("\n")
    }

    fn tsv(&self) -> String {
        self.lines()
            .map(|row| {
                row.iter()
                    .map(|cell| {
                        let mut text = cell.text.clone();
                        for image in cell.images.iter().rev() {
                            text.insert_str(image.at, &image.alt);
                        }
                        if text.contains(['\t', '\r', '\n', '"']) {
                            format!("\"{}\"", text.replace('"', "\"\""))
                        } else {
                            text
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("\t")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub(super) fn card(
        self: &Arc<Self>,
        render: &Markdown,
        id: &str,
        style: MarkdownStyle,
        cx: &App,
    ) -> AnyElement {
        // Resolve highlights here, in document order, before GPUI lays out the card.
        Card {
            id: id.to_owned(),
            content: self.content(render, id, style, false, cx),
            table: self.clone(),
            extras: render.extras.clone(),
        }
        .into_any_element()
    }

    fn content(
        &self,
        render: &Markdown,
        id: &str,
        style: MarkdownStyle,
        sheet: bool,
        cx: &App,
    ) -> Vec<Vec<AnyElement>> {
        let p = cx.palette();
        self.lines()
            .enumerate()
            .map(|(r, row)| {
                row.iter()
                    .enumerate()
                    .map(|(c, cell)| {
                        let face = if r == 0 {
                            HEADER
                        } else if code_only(cell) {
                            TextStyle::new(12.5).mono().line_height(21. / 12.5)
                        } else if sheet && c == 0 {
                            BODY.weight(500.)
                        } else {
                            BODY
                        };
                        render.text(
                            &format!("{id}.{r}.{c}"),
                            cell,
                            style,
                            face,
                            if r == 0 { p.t200 } else { p.fg },
                            cx,
                        )
                    })
                    .collect()
            })
            .collect()
    }
}

struct Grid<'a> {
    table: &'a Table,
    columns: &'a [ColumnMeasure],
    widths: &'a [f32],
}

impl Grid<'_> {
    fn row(
        &self,
        r: usize,
        content: Vec<AnyElement>,
        pinned: Option<&ScrollHandle>,
        cx: &App,
    ) -> Div {
        let p = cx.palette();
        let mut cells = content.into_iter().enumerate().map(|(c, text)| {
            let column = self.columns[c];
            let mut align = self.table.alignments[c];
            if align == Alignment::None && column.numeric {
                align = Alignment::Right;
            }
            div()
                .flex_none()
                .w(px(self.widths[c]))
                .overflow_hidden()
                .debug_selector(|| format!("md-cell-{r}-{c}"))
                .px(px(12.))
                .py(px(if r == 0 { 8. } else { 10. }))
                .when(column.nowrap(), |d| d.whitespace_nowrap())
                .when(align == Alignment::Right, |d| d.text_right())
                .when(align == Alignment::Center, |d| d.text_center())
                .child(text)
        });
        let row = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_start()
            .when(r == 0, |d| d.bg(p.bg90))
            .when(r == 0 || r < self.table.rows.len(), |d| {
                d.border_b_1().border_color(p.border)
            });
        let Some(scroll) = pinned else {
            return row.children(cells);
        };
        // The fixed cell participates in the row's height. A separate clip
        // begins *after* it, so no scrolling glyph can paint under the label.
        let row = row.children(cells.next());
        if self.widths.len() <= 1 {
            return row;
        }
        row.child(
            div().flex_1().min_w_0().overflow_hidden().child(
                div()
                    .id(("table-scroll", r))
                    .w_full()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .track_scroll(scroll)
                    .child(
                        div()
                            .w(px(self.widths[1..].iter().sum()))
                            .flex()
                            .flex_row()
                            .items_start()
                            .children(cells),
                    ),
            ),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(self.widths[0] - 1.))
                .w(px(1.))
                .bg(p.grabber),
        )
    }
}

#[derive(IntoElement)]
struct Card {
    id: String,
    content: Vec<Vec<AnyElement>>,
    table: Arc<Table>,
    extras: Extras,
}

// Scrolling and rotating only change the viewport. Reuse shaped widths until
// the message changes (including when the next streaming chunk arrives).
struct CardState {
    table: Arc<Table>,
    columns: Rc<[ColumnMeasure]>,
    scroll: ScrollHandle,
}

impl RenderOnce for Card {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(
            SharedString::from(format!("table-state-{}", self.id)),
            cx,
            |window, _| CardState {
                table: self.table.clone(),
                columns: self.table.measure(window).into(),
                scroll: ScrollHandle::new(),
            },
        );
        if state.read(cx).table != self.table {
            state.update(cx, |state, _| {
                state.table = self.table.clone();
                state.columns = self.table.measure(window).into();
            });
        }
        let scroll = state.read(cx).scroll.clone();
        let columns = state.read(cx).columns.clone();
        let mut available = f32::from(scroll.bounds().size.width);
        if available <= 0. {
            available =
                f32::from(window.viewport_size().width) - 2. * super::super::rows::GUTTER - 2.;
        }
        let widths = column_widths(&columns, available, WidthLimits::Inline);
        let grid = Grid {
            table: &self.table,
            columns: &columns,
            widths: &widths,
        };
        let p = cx.palette().clone();
        let mut card = div()
            .id(SharedString::from(format!("table-{}", self.id)))
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .border_1()
            .border_color(p.border)
            .rounded(px(12.))
            .bg(p.bg)
            .overflow_hidden();
        let mut bar = div()
            .flex_none()
            .h(px(36.))
            .pl(px(12.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex_1()
                    .text_style(TextStyle::new(12.5))
                    .text_color(p.t300)
                    .child(format!("Table · {} columns", columns.len())),
            );
        if let Some(shell) = self.extras.shell.clone() {
            let actions = Actions {
                table: self.table.clone(),
                columns: columns.clone(),
                shell,
                extras: self.extras,
            };
            for (icon_name, expand) in [("copy", false), ("maximize-2", true)] {
                let actions = actions.clone();
                bar = bar.child(
                    div()
                        .id(icon_name)
                        .size(px(36.))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .active(|s| s.bg(p.pressed))
                        .child(icon(icon_name, 15., p.t300))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions.show(expand, cx)
                        }),
                );
            }
            card = card.child(long_press_target(move |_, cx| actions.show(false, cx)));
        }
        let header_height = Rc::new(Cell::new(px(0.)));
        let measured = header_height.clone();
        let rows = div()
            .flex()
            .flex_col()
            .w(px(widths.iter().sum()))
            .children(
                self.content
                    .into_iter()
                    .enumerate()
                    .map(|(r, row)| grid.row(r, row, None, cx)),
            )
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(header) = bounds.first() {
                    measured.set(header.size.height);
                }
            });
        card.child(bar).child(
            div()
                .relative()
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id("md-scroll")
                        .w_full()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .track_scroll(&scroll)
                        .child(rows),
                )
                .child(
                    canvas(
                        move |bounds, window, _| {
                            // A table nested in a list or quote can be narrower than the reply.
                            if (f32::from(bounds.size.width) - available).abs() > 0.5 {
                                window.request_animation_frame();
                            }
                        },
                        move |bounds, _, window, _| {
                            let x = -scroll.offset().x;
                            let top = header_height.get();
                            for (show, left, width, angle) in [
                                (x > px(0.), bounds.left(), px(16.), 270.),
                                (
                                    x < scroll.max_offset().x,
                                    bounds.right() - px(28.),
                                    px(28.),
                                    90.,
                                ),
                            ] {
                                if !show {
                                    continue;
                                }
                                for (y, h, color) in [
                                    (bounds.top(), top, p.bg90),
                                    (bounds.top() + top, bounds.size.height - top, p.bg),
                                ] {
                                    let gradient = linear_gradient(
                                        angle,
                                        linear_color_stop(color.opacity(0.), 0.),
                                        linear_color_stop(color, 1.),
                                    );
                                    window.paint_quad(fill(
                                        Bounds::new(point(left, y), size(width, h)),
                                        gradient,
                                    ));
                                }
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                ),
        )
    }
}

#[derive(Clone)]
struct Actions {
    table: Arc<Table>,
    columns: Rc<[ColumnMeasure]>,
    shell: Shell,
    extras: Extras,
}

#[derive(Clone, Copy)]
enum Format {
    Markdown,
    Tsv,
}

impl Actions {
    fn show(&self, expanded: bool, cx: &mut App) {
        let view = cx.new(|_| Sheet {
            actions: self.clone(),
            expanded,
            scroll: ScrollHandle::new(),
        });
        self.shell
            .sheets
            .update(cx, |s, cx| s.present(view.into(), expanded, cx));
    }

    fn copy(&self, format: Format, cx: &mut App) {
        let (text, message) = match format {
            Format::Markdown => (self.table.markdown(), "Copied as Markdown"),
            Format::Tsv => (self.table.tsv(), "Copied as TSV"),
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.shell.toasts.update(cx, |t, cx| t.title(message, cx));
    }
}

struct Sheet {
    actions: Actions,
    expanded: bool,
    scroll: ScrollHandle,
}

impl Render for Sheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let sheets = self.actions.shell.sheets.clone();
        let bar = sheet_bar(
            "Table",
            None,
            "Done",
            move |_, _, cx| sheets.update(cx, |s, cx| s.dismiss(cx)),
            cx,
        );
        let root = div().flex().flex_col().child(bar);
        if !self.expanded {
            let copy = |id, title, format| {
                let actions = self.actions.clone();
                MenuItem::new(id, title)
                    .icon("copy")
                    .on_click(move |_, _, cx| {
                        actions.shell.sheets.update(cx, |s, cx| s.dismiss(cx));
                        actions.copy(format, cx);
                    })
                    .into_any_element()
            };
            let actions = self.actions.clone();
            return root.child(sheet_menu([
                copy("md", "Copy as Markdown", Format::Markdown),
                copy("tsv", "Copy as TSV", Format::Tsv),
                MenuItem::new("expand", "Expand")
                    .icon("maximize-2")
                    .on_click(move |_, _, cx| actions.show(true, cx))
                    .into_any_element(),
            ]));
        }
        let table = &self.actions.table;
        let safe = window.insets().safe_area;
        let available = f32::from(window.viewport_size().width - safe.left - safe.right);
        let columns = &self.actions.columns;
        let widths = column_widths(columns, available, WidthLimits::Sheet);
        let grid = Grid {
            table,
            columns,
            widths: &widths,
        };
        let render = Markdown {
            extras: &self.actions.extras,
            ordinal: Cell::new(0),
            code_index: Cell::new(0),
            unfinished_code: None,
            artifacts: &[],
        };
        let content = table.content(&render, "expanded", MarkdownStyle::new(14., p.fg), true, cx);
        let mut rows = content
            .into_iter()
            .enumerate()
            .map(|(r, row)| grid.row(r, row, Some(&self.scroll), cx));
        let button = |label, format| {
            let actions = self.actions.clone();
            div()
                .id(label)
                .flex_1()
                .h(px(44.))
                .rounded(px(10.))
                .bg(control_fill(cx))
                .flex()
                .gap(px(8.))
                .items_center()
                .justify_center()
                .text_style(TextStyle::new(15.).weight(500.))
                .text_color(p.fg)
                .active(|s| s.bg(p.pressed))
                .child(icon("copy", 16., p.fg))
                .child(label)
                .on_click(move |_, _, cx| actions.copy(format, cx))
        };
        root.size_full()
            .pl(safe.left)
            .pr(safe.right)
            .child(
                div()
                    .pl(px(14.))
                    .pb(px(8.))
                    .text_style(TextStyle::new(12.))
                    .text_color(p.t300)
                    .child(format!(
                        "{} columns · {} rows",
                        columns.len(),
                        table.rows.len()
                    )),
            )
            .children(rows.next())
            .child(
                div()
                    .id("expanded-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .restrict_scroll_to_axis()
                    .flex()
                    .flex_col()
                    .children(rows),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .p(px(12.))
                    .gap(px(10.))
                    .border_t_1()
                    .border_color(p.border)
                    .child(button("Copy Markdown", Format::Markdown))
                    .child(button("Copy TSV", Format::Tsv)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::super::{markdown, parse, Block};
    use super::*;

    #[test]
    fn markdown_and_tsv_keep_cells_and_alignment() {
        let source = r#"| lowerCase | value | Docs | Qty |
| :--- | :---: | --- | ---: |
| **例** | `a\|b` | [link](https://example.org) | 42 |
| x\|y | a | b | 0 |"#;
        let blocks = parse(source);
        let Block::Table(table) = &blocks[0] else {
            panic!()
        };
        assert_eq!(table.markdown(), source);
        assert_eq!(parse(&table.markdown()), blocks);
        assert_eq!(
            table.tsv(),
            "lowerCase\tvalue\tDocs\tQty\n例\ta|b\tlink\t42\nx|y\ta\tb\t0"
        );
    }

    #[test]
    fn copying_a_quoted_table_keeps_empty_cells_without_the_quote_markers() {
        let blocks = parse("> | A | B |\n> |---|---|\n> | a |\n> | b | c |");
        let Block::Quote(quote) = &blocks[0] else {
            panic!()
        };
        let Block::Table(table) = &quote[0] else {
            panic!()
        };
        assert_eq!(
            table.markdown(),
            "| A | B |\n| --- | --- |\n| a |  |\n| b | c |"
        );
        assert_eq!(table.tsv(), "A\tB\na\t\nb\tc");
    }

    #[test]
    fn tsv_quotes_control_characters_and_doubles_quotes() {
        let table = Table {
            header: vec![Inline {
                text: "a\tb\n\"c\"".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(table.tsv(), "\"a\tb\n\"\"c\"\"\"");
    }

    struct Example;

    impl Render for Example {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().w(px(357.)).child(markdown(
                "example",
                "| a | b | c | d | e |\n|---|---|---|---|---|\n|1|2|3|4|5|",
                MarkdownStyle::new(14., cx.palette().fg),
                cx,
            ))
        }
    }

    #[gpui::test]
    fn five_short_columns_render_at_their_minimum_even_on_a_phone(cx: &mut gpui::TestAppContext) {
        cx.update(crate::theme::Theme::install_for_tests);
        let window = cx.open_window(size(px(393.), px(852.)), |_, _| Example);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let head = cx.debug_bounds("md-cell-0-0").unwrap();
        let last = cx.debug_bounds("md-cell-1-4").unwrap();
        assert_eq!(head.size.width, px(84.));
        assert_eq!(last.left() - head.left(), px(336.));
        assert_eq!(last.size.height, px(41.));
    }
}
