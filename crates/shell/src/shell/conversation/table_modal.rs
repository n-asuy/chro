//! A Markdown table's copy actions and its expanded dialog.
//!
//! Hovering a table shows a small action pill above its top right corner, so
//! the actions never cover a cell. The pill copies the table as TSV or as its
//! Markdown source, and opens the table in a dialog whose header row and first
//! column stay in place while the body scrolls on both axes.

use super::*;
use gpui::{Rgba, Stateful};

/// Height of the hover pill, its 1px border included.
const TABLE_PILL_HEIGHT: f32 = 32.0;
/// Space between the pill and the table it acts on.
const TABLE_PILL_GAP: f32 = 4.0;
/// Widest a column of the expanded table grows before its cells truncate.
const MODAL_COLUMN_MAX_WIDTH: f32 = 480.0;
const MODAL_ROW_HEIGHT: f32 = 38.0;
const MODAL_HEADER_ROW_HEIGHT: f32 = 40.0;
const MODAL_TITLE_HEIGHT: f32 = 52.0;
const MODAL_FOOTER_HEIGHT: f32 = 40.0;
/// Space the dialog leaves to the window edge on each side.
const MODAL_INSET_X: f32 = 52.0;
const MODAL_INSET_Y: f32 = 44.0;
const MODAL_MAX_WIDTH: f32 = 1440.0;
const MODAL_MAX_HEIGHT: f32 = 1000.0;

/// Told when the pointer enters or leaves an inline table.
pub(super) type TableHoverListener = Box<dyn Fn(&bool, &mut Window, &mut App)>;

/// What a table copy puts on the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::shell) enum TableCopyKind {
    /// Tab-separated cells, one row per line, as a spreadsheet pastes them.
    Tsv,
    /// The table's own pipe-table source.
    Markdown,
}

impl TableCopyKind {
    pub(super) const ALL: [Self; 2] = [Self::Tsv, Self::Markdown];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Tsv => "TSV",
            Self::Markdown => "Markdown",
        }
    }

    fn slug(self) -> &'static str {
        match self {
            Self::Tsv => "tsv",
            Self::Markdown => "markdown",
        }
    }
}

/// One pipe table: its cells as written, and its Markdown source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) struct TableText {
    /// Cell sources per row, header row first.
    rows: Vec<Vec<String>>,
    /// The table's lines exactly as the message wrote them.
    markdown: String,
    aligns: Vec<ConversationTableAlign>,
}

impl TableText {
    pub(super) fn new(
        content: &str,
        lines: &[parser::ParsedLine],
        line_indices: &[usize],
        rows: Vec<Vec<String>>,
        aligns: Vec<ConversationTableAlign>,
    ) -> Self {
        let markdown = line_indices
            .iter()
            .filter_map(|index| lines.get(*index))
            .filter_map(|line| content.get(line.line_range.clone()))
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n");
        Self {
            rows,
            markdown,
            aligns,
        }
    }

    /// Columns of the widest row.
    pub(super) fn columns(&self) -> usize {
        self.rows.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// Rows under the header.
    pub(super) fn body_rows(&self) -> usize {
        self.rows.len().saturating_sub(1)
    }

    /// Every cell as the reader sees it: inline Markdown resolved to its text,
    /// short rows padded to the table's width.
    pub(super) fn cells(&self) -> Vec<Vec<String>> {
        let columns = self.columns();
        self.rows
            .iter()
            .map(|row| {
                (0..columns)
                    .map(|column| {
                        row.get(column)
                            .map(|cell| table_cell_text(cell))
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect()
    }

    pub(super) fn copy_text(&self, kind: TableCopyKind) -> String {
        match kind {
            TableCopyKind::Markdown => self.markdown.clone(),
            TableCopyKind::Tsv => self
                .cells()
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|cell| cell.replace(['\t', '\r', '\n'], " "))
                        .collect::<Vec<_>>()
                        .join("\t")
                })
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }
}

/// A cell's visible text: code spans without their backticks, links as their
/// labels, images as their alt text.
pub(super) fn table_cell_text(source: &str) -> String {
    conversation_inline_pieces(source)
        .into_iter()
        .map(|piece| match piece {
            ConversationInlinePiece::Text(inline) => inline.text,
            ConversationInlinePiece::Image { alt, .. } => alt,
        })
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

fn counted(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// "14 行 × 7 列": the body rows and the columns of a table.
pub(super) fn table_size_label(rows: usize, columns: usize, locale: Locale) -> String {
    if locale == Locale::Ja {
        format!("{rows} 行 × {columns} 列")
    } else {
        format!("{} × {}", counted(rows, "row"), counted(columns, "column"))
    }
}

/// The notice a finished copy shows beside the pill.
pub(super) fn table_copied_notice(
    kind: TableCopyKind,
    rows: usize,
    columns: usize,
    locale: Locale,
) -> String {
    let size = table_size_label(rows, columns, locale);
    if locale == Locale::Ja {
        format!("{} をコピーしました · {size}", kind.label())
    } else {
        format!("Copied {} · {size}", kind.label())
    }
}

/// The clipboard notice's surface, dark in both themes.
fn notice_colors() -> (Rgba, Rgba) {
    if p::is_dark() {
        (p::hex(0x2e2e2e), p::hex(0xdfe1e5))
    } else {
        (p::hex(0x17181b), p::hex(0xffffff))
    }
}

/// A quiet text button: the pill's actions and the dialog's header actions.
fn table_action_button(
    id: SharedString,
    glyph: Option<&'static str>,
    label: &'static str,
    done: bool,
    height: f32,
) -> Stateful<Div> {
    let color = if done { p::added() } else { p::muted() };
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector)
        .flex_none()
        .h(px(height))
        .px(px(8.0))
        .rounded(px(5.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .text_size(px(12.0))
        .text_color(color)
        .cursor_pointer()
        .hover(|style| style.bg(p::hover()).text_color(p::text()))
        .when_some(glyph, |button, glyph| {
            button.child(icon(if done { "check" } else { glyph }, 13.0, color))
        })
        .when(done && glyph.is_none(), |button| {
            button.child(icon("check", 13.0, color))
        })
        .child(label)
}

impl ChroShell {
    pub(super) fn table_copy_key(tab_id: TabId, identity: &str, kind: TableCopyKind) -> String {
        format!("table:{tab_id}:{identity}:{}", kind.slug())
    }

    /// The copy of the table `identity` that finished last, while its check
    /// mark still shows.
    fn table_copied(&self, tab_id: TabId, identity: &str) -> Option<TableCopyKind> {
        TableCopyKind::ALL
            .into_iter()
            .filter_map(|kind| {
                self.conversation_views
                    .copied_messages
                    .get(&Self::table_copy_key(tab_id, identity, kind))
                    .map(|generation| (kind, *generation))
            })
            .max_by_key(|(_, generation)| *generation)
            .map(|(kind, _)| kind)
    }

    pub(super) fn copy_table(
        &mut self,
        tab_id: TabId,
        identity: &str,
        table: &TableText,
        kind: TableCopyKind,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(table.copy_text(kind)));
        // Only the latest copy keeps its check mark.
        for other in TableCopyKind::ALL {
            self.conversation_views
                .copied_messages
                .remove(&Self::table_copy_key(tab_id, identity, other));
        }
        self.mark_message_copied(Self::table_copy_key(tab_id, identity, kind), cx);
    }

    /// Tracks the pointer over a table or its pill. Either keeps the pill up,
    /// so moving from the table onto the pill above it never hides it.
    fn set_table_hover(&mut self, key: String, hovered: bool, cx: &mut Context<Self>) {
        let hovers = &mut self.conversation_views.hovered_tables;
        let changed = if hovered {
            hovers.insert(key)
        } else {
            hovers.remove(&key)
        };
        if changed {
            cx.notify();
        }
    }

    /// The pill and the copy notice an inline table shows while the pointer
    /// is on it. Both sit above the table, never over a cell.
    pub(super) fn table_actions(
        &self,
        tab_id: TabId,
        identity: &str,
        table: Rc<TableText>,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, TableHoverListener) {
        let hover_key = format!("{tab_id}:{identity}");
        let pill_key = format!("{hover_key}:pill");
        let hovers = &self.conversation_views.hovered_tables;
        let copied = self.table_copied(tab_id, identity);
        let visible = hovers.contains(&hover_key) || hovers.contains(&pill_key) || copied.is_some();
        let table_hover = {
            let shell = cx.weak_entity();
            Box::new(move |hovered: &bool, _: &mut Window, cx: &mut App| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.set_table_hover(hover_key.clone(), *hovered, cx);
                });
            }) as TableHoverListener
        };
        if !visible {
            return (Vec::new(), table_hover);
        }
        let locale = self.locale();
        let copy_button = |kind: TableCopyKind| {
            let shell = cx.weak_entity();
            let table = table.clone();
            let identity = identity.to_string();
            table_action_button(
                SharedString::from(format!("table-copy-{}-{identity}", kind.slug())),
                (kind == TableCopyKind::Tsv).then_some("copy"),
                kind.label(),
                copied == Some(kind),
                24.0,
            )
            .on_click(move |event: &ClickEvent, _window, cx| {
                if !event.standard_click() {
                    return;
                }
                cx.stop_propagation();
                let _ = shell.update(cx, |shell, cx| {
                    shell.copy_table(tab_id, &identity, &table, kind, cx);
                });
            })
        };
        let expand = {
            let shell = cx.weak_entity();
            let table = table.clone();
            let identity = identity.to_string();
            table_action_button(
                SharedString::from(format!("table-expand-{identity}")),
                Some("maximize-2"),
                if locale == Locale::Ja {
                    "拡大"
                } else {
                    "Expand"
                },
                false,
                24.0,
            )
            .on_click(move |event: &ClickEvent, window, cx| {
                if !event.standard_click() {
                    return;
                }
                cx.stop_propagation();
                let _ = shell.update(cx, |shell, cx| {
                    shell.open_table_modal(tab_id, identity.clone(), table.clone(), window, cx);
                });
            })
        };
        let pill_shell = cx.weak_entity();
        let buttons = div()
            .h(px(TABLE_PILL_HEIGHT))
            .flex()
            .items_center()
            .gap(px(2.0))
            .px(px(3.0))
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .shadow(p::popover_shadows())
            .font_family(p::FONT)
            .child(copy_button(TableCopyKind::Tsv))
            .child(copy_button(TableCopyKind::Markdown))
            .child(
                div()
                    .w(px(1.0))
                    .h(px(14.0))
                    .mx(px(2.0))
                    .bg(p::card_border()),
            )
            .child(expand);
        let pill = div()
            .id(SharedString::from(format!("table-actions-{identity}")))
            .debug_selector(|| format!("table-actions-{identity}"))
            .absolute()
            .top(px(-(TABLE_PILL_HEIGHT + TABLE_PILL_GAP)))
            .right_0()
            // Keep the gap transparent but hoverable on the way to the buttons.
            .pb(px(TABLE_PILL_GAP))
            .occlude()
            .on_hover(move |hovered, _window, cx| {
                let _ = pill_shell.update(cx, |shell, cx| {
                    shell.set_table_hover(pill_key.clone(), *hovered, cx);
                });
            })
            .child(buttons);
        let notice = copied.map(|kind| {
            let (background, foreground) = notice_colors();
            div()
                .id(SharedString::from(format!("table-copied-{identity}")))
                .debug_selector(|| format!("table-copied-{identity}"))
                .absolute()
                .top(px(-(TABLE_PILL_HEIGHT + TABLE_PILL_GAP)))
                .left_0()
                .h(px(TABLE_PILL_HEIGHT))
                .px(px(12.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .gap(px(7.0))
                .bg(background)
                .shadow(p::popover_shadows())
                .font_family(p::FONT)
                .text_size(px(12.5))
                .text_color(foreground)
                .whitespace_nowrap()
                .child(icon("check", 14.0, p::added()))
                .child(table_copied_notice(
                    kind,
                    table.body_rows(),
                    table.columns(),
                    locale,
                ))
        });
        // Both are the table frame's own children: an absolute element is
        // placed against its parent, so a wrapper would move them.
        let mut actions = notice
            .map(IntoElement::into_any_element)
            .into_iter()
            .collect::<Vec<_>>();
        actions.push(pill.into_any_element());
        (actions, table_hover)
    }

    pub(super) fn open_table_modal(
        &mut self,
        tab_id: TabId,
        identity: String,
        table: Rc<TableText>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = window.focused(cx);
        let shell = cx.weak_entity();
        let locale = self.locale();
        let modal =
            cx.new(|cx| TableModal::new(shell, tab_id, identity, &table, locale, previous, cx));
        let focus = modal.read(cx).focus.clone();
        focus.focus(window, cx);
        self.conversation_views.table_modal = Some((tab_id, modal));
        cx.notify();
    }

    pub(super) fn close_table_modal(&mut self, cx: &mut Context<Self>) {
        if self.conversation_views.table_modal.take().is_some() {
            cx.notify();
        }
    }

    /// The expanded table of `tab_id`, drawn above the whole window.
    pub(super) fn table_modal_overlay(&self, tab_id: TabId) -> Option<AnyElement> {
        let (owner, modal) = self.conversation_views.table_modal.as_ref()?;
        (*owner == tab_id).then(|| {
            deferred(
                anchored()
                    .position(point(px(0.0), px(0.0)))
                    .child(modal.clone()),
            )
            .with_priority(50)
            .into_any_element()
        })
    }
}

/// An expanded table: a dialog whose header row and first column stay put
/// while the body scrolls under them.
pub(in crate::shell) struct TableModal {
    shell: WeakEntity<ChroShell>,
    tab_id: TabId,
    identity: String,
    table: Rc<TableText>,
    cells: Vec<Vec<String>>,
    aligns: Vec<ConversationTableAlign>,
    widths: Vec<f32>,
    locale: Locale,
    /// "表" / "Table", from the catalog.
    title: SharedString,
    pub(super) focus: FocusHandle,
    previous: Option<FocusHandle>,
    /// The body's scroll position, which the header row and the first column
    /// follow on one axis each.
    pub(super) scroll: ScrollHandle,
    copied: Option<(TableCopyKind, u64)>,
    copy_generation: u64,
}

impl TableModal {
    fn new(
        shell: WeakEntity<ChroShell>,
        tab_id: TabId,
        identity: String,
        table: &Rc<TableText>,
        locale: Locale,
        previous: Option<FocusHandle>,
        cx: &mut Context<Self>,
    ) -> Self {
        let cells = table.cells();
        let widths = conversation_table_natural_columns(&cells)
            .into_iter()
            .map(|width| width.min(MODAL_COLUMN_MAX_WIDTH))
            .collect();
        Self {
            shell,
            tab_id,
            identity,
            table: table.clone(),
            cells,
            aligns: table.aligns.clone(),
            widths,
            locale,
            title: locale.original_text(T::EdgePanelTable).into(),
            focus: cx.focus_handle(),
            previous,
            scroll: ScrollHandle::new(),
            copied: None,
            copy_generation: 0,
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(previous) = self.previous.take() {
            previous.focus(window, cx);
        }
        let _ = self
            .shell
            .update(cx, |shell, cx| shell.close_table_modal(cx));
    }

    fn copy(&mut self, kind: TableCopyKind, cx: &mut Context<Self>) {
        let (tab_id, identity, table) = (self.tab_id, self.identity.clone(), self.table.clone());
        let _ = self.shell.update(cx, |shell, cx| {
            shell.copy_table(tab_id, &identity, &table, kind, cx);
        });
        self.copy_generation = self.copy_generation.wrapping_add(1);
        let generation = self.copy_generation;
        self.copied = Some((kind, generation));
        cx.notify();
        cx.spawn(async move |modal, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1_500))
                .await;
            let _ = modal.update(cx, |modal, cx| {
                if modal
                    .copied
                    .is_some_and(|(_, current)| current == generation)
                {
                    modal.copied = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn cell(&self, text: &str, width: f32, height: f32, header: bool, column: usize) -> Div {
        div()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .px(px(CONVERSATION_TABLE_CELL_PADDING_X))
            .flex()
            .items_center()
            .map(|cell| match self.aligns.get(column) {
                Some(ConversationTableAlign::Center) => cell.justify_center(),
                Some(ConversationTableAlign::End) => cell.justify_end(),
                _ => cell.justify_start(),
            })
            .border_b_1()
            .border_color(p::card_border())
            .when(column > 1, |cell| cell.border_l_1())
            .when(header, |cell| {
                cell.bg(p::surface_secondary())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
            })
            .when(column == 0 && !header, |cell| {
                cell.font_weight(gpui::FontWeight::MEDIUM)
            })
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(text.to_string()),
            )
    }
}

impl Render for TableModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let width = (f32::from(viewport.width) - MODAL_INSET_X * 2.0).clamp(0.0, MODAL_MAX_WIDTH);
        let height =
            (f32::from(viewport.height) - MODAL_INSET_Y * 2.0).clamp(0.0, MODAL_MAX_HEIGHT);
        let ja = self.locale == Locale::Ja;
        let offset = self.scroll.offset();
        let first_width = self.widths.first().copied().unwrap_or_default();
        let body_width = self.widths.iter().skip(1).sum::<f32>();
        let body_rows = self.cells.len().saturating_sub(1);
        let scrolled_sideways = offset.x < px(0.0);
        let copied = self.copied.map(|(kind, _)| kind);

        let header_cells = self
            .cells
            .first()
            .map(|row| {
                row.iter()
                    .enumerate()
                    .skip(1)
                    .map(|(column, text)| {
                        self.cell(
                            text,
                            self.widths[column],
                            MODAL_HEADER_ROW_HEIGHT,
                            true,
                            column,
                        )
                        .id(SharedString::from(format!("table-modal-header-{column}")))
                        .debug_selector(move || format!("table-modal-header-{column}"))
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let corner = self
            .cells
            .first()
            .and_then(|row| row.first())
            .map(|text| self.cell(text, first_width, MODAL_HEADER_ROW_HEIGHT, true, 0));
        let first_column = self
            .cells
            .iter()
            .enumerate()
            .skip(1)
            .map(|(row, cells)| {
                self.cell(
                    cells.first().map(String::as_str).unwrap_or_default(),
                    first_width,
                    MODAL_ROW_HEIGHT,
                    false,
                    0,
                )
                .bg(p::card_bg())
                .id(SharedString::from(format!("table-modal-row-label-{row}")))
                .debug_selector(move || format!("table-modal-row-label-{row}"))
            })
            .collect::<Vec<_>>();
        let body = self
            .cells
            .iter()
            .skip(1)
            .map(|cells| {
                div()
                    .flex()
                    .children(cells.iter().enumerate().skip(1).map(|(column, text)| {
                        self.cell(text, self.widths[column], MODAL_ROW_HEIGHT, false, column)
                    }))
            })
            .collect::<Vec<_>>();

        let pinned_edge = if scrolled_sideways {
            p::border_strong()
        } else {
            p::card_border()
        };
        let grid = div()
            .id("table-modal-grid")
            .flex_1()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .text_size(px(13.5))
            .text_color(p::text())
            // Native elastic scrolling adds a visual displacement that the
            // handle's offset excludes. Use one bounded offset for all three
            // panes, including when a gesture continues past an edge.
            .on_scroll(cx.listener(|modal, event: &ScrollEvent, window, cx| {
                cx.stop_propagation();
                let delta = event.delta.pixel_delta(window.line_height());
                let max = modal.scroll.max_offset();
                let current = modal.scroll.offset();
                let next = point(
                    (current.x + delta.x).clamp(-max.x, px(0.0)),
                    (current.y + delta.y).clamp(-max.y, px(0.0)),
                );
                if next != current {
                    modal.scroll.set_offset(next);
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id("table-modal-body")
                    .debug_selector(|| "table-modal-body".into())
                    .absolute()
                    .top(px(MODAL_HEADER_ROW_HEIGHT))
                    .left(px(first_width))
                    .right_0()
                    .bottom_0()
                    .overflow_hidden()
                    .track_scroll(&self.scroll)
                    .child(
                        div()
                            .debug_selector(|| "table-modal-cells".into())
                            .flex_none()
                            .w(px(body_width))
                            .h(px(MODAL_ROW_HEIGHT * body_rows as f32))
                            .flex()
                            .flex_col()
                            .children(body),
                    ),
            )
            // The header row follows it sideways.
            .child(
                div()
                    .id("table-modal-header")
                    .absolute()
                    .top_0()
                    .left(px(first_width))
                    .right_0()
                    .h(px(MODAL_HEADER_ROW_HEIGHT))
                    .overflow_hidden()
                    .bg(p::surface_secondary())
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(offset.x)
                            .w(px(body_width))
                            .flex()
                            .children(header_cells),
                    ),
            )
            // The first column follows it down.
            .child(
                div()
                    .id("table-modal-first-column")
                    .absolute()
                    .top(px(MODAL_HEADER_ROW_HEIGHT))
                    .left_0()
                    .w(px(first_width))
                    .bottom_0()
                    .overflow_hidden()
                    .bg(p::card_bg())
                    .border_r_1()
                    .border_color(pinned_edge)
                    .child(
                        div()
                            .absolute()
                            .top(offset.y)
                            .left_0()
                            .w(px(first_width))
                            .flex()
                            .flex_col()
                            .children(first_column),
                    ),
            )
            .child(
                div()
                    .id("table-modal-corner")
                    .absolute()
                    .top_0()
                    .left_0()
                    .w(px(first_width))
                    .h(px(MODAL_HEADER_ROW_HEIGHT))
                    .border_r_1()
                    .border_color(pinned_edge)
                    .children(corner),
            )
            .when(scrolled_sideways, |grid| {
                // The pinned column casts a soft edge over the cells sliding
                // under it.
                grid.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(first_width))
                        .w(px(8.0))
                        .bg(gpui::linear_gradient(
                            90.0,
                            gpui::linear_color_stop(p::alpha(0x000000, 0.14), 0.0),
                            gpui::linear_color_stop(p::alpha(0x000000, 0.0), 1.0),
                        )),
                )
            });

        let close_button = div()
            .id("table-modal-close")
            .size(px(28.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()))
            .on_click(cx.listener(|modal, _: &ClickEvent, window, cx| {
                cx.stop_propagation();
                modal.close(window, cx);
            }))
            .child(icon("x", 16.0, p::muted()));
        let header = div()
            .h(px(MODAL_TITLE_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.0))
            .pl(px(18.0))
            .pr(px(10.0))
            .border_b_1()
            .border_color(p::card_border())
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p::text())
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(p::muted())
                    .child(table_size_label(body_rows, self.widths.len(), self.locale)),
            )
            .child(div().flex_1())
            .children(TableCopyKind::ALL.map(|kind| {
                table_action_button(
                    SharedString::from(format!("table-modal-copy-{}", kind.slug())),
                    (kind == TableCopyKind::Tsv).then_some("copy"),
                    kind.label(),
                    copied == Some(kind),
                    28.0,
                )
                .on_click(cx.listener(
                    move |modal, _: &ClickEvent, _window, cx| {
                        cx.stop_propagation();
                        modal.copy(kind, cx);
                    },
                ))
            }))
            .child(close_button);
        let footer = div()
            .h(px(MODAL_FOOTER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(18.0))
            .border_t_1()
            .border_color(p::card_border())
            .text_size(px(11.5))
            .text_color(p::quiet_text())
            .child(if ja {
                "見出し行と 1 列目は固定です。横にスクロールできます"
            } else {
                "Header row and first column stay fixed · scrolls sideways"
            })
            .child(div().flex_1())
            .child(
                div()
                    .px(px(5.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(p::card_border())
                    .font_family(p::MONO_FONT)
                    .text_size(px(11.0))
                    .child("Esc"),
            )
            .child(if ja { "閉じる" } else { "close" });

        let backdrop_close = cx.listener(|modal: &mut Self, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            modal.close(window, cx);
        });
        div()
            .id("table-modal-backdrop")
            .w(viewport.width)
            .h(viewport.height)
            .occlude()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|modal, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    modal.close(window, cx);
                }
                cx.stop_propagation();
            }))
            .on_click(backdrop_close)
            .flex()
            .items_center()
            .justify_center()
            .bg(p::backdrop())
            .font_family(p::FONT)
            .child(
                div()
                    .id("table-modal")
                    .debug_selector(|| "table-modal".into())
                    .w(px(width))
                    .h(px(height))
                    .flex()
                    .flex_col()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow(p::popover_shadows())
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(header)
                    .child(grid)
                    .child(footer),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(markdown: &str) -> TableText {
        let document = parser::parse_vault_document(markdown);
        let indices = (0..document.lines.len()).collect::<Vec<_>>();
        let rows = conversation_table_rows(markdown, &document.lines, &indices);
        let aligns = conversation_table_aligns(markdown, &document.lines, &indices);
        TableText::new(markdown, &document.lines, &indices, rows, aligns)
    }

    #[test]
    fn tsv_copies_visible_cell_text_and_pads_short_rows() {
        let table = table(
            "| Registry | State | Page |\n| --- | :---: | --- |\n| **Acme** | `listed` | [acme/app](https://example.com/acme/app) |\n| Beta | review |",
        );
        assert_eq!(table.columns(), 3);
        assert_eq!(table.body_rows(), 2);
        assert_eq!(
            table.copy_text(TableCopyKind::Tsv),
            "Registry\tState\tPage\nAcme\tlisted\tacme/app\nBeta\treview\t"
        );
    }

    #[test]
    fn markdown_copy_is_the_table_source_line_for_line() {
        let source = "| a | b |\n| --- | --- |\n| `x|y` | 2 |";
        let table = table(source);
        assert_eq!(table.copy_text(TableCopyKind::Markdown), source);
    }

    #[test]
    fn copy_notices_count_body_rows_and_columns_in_both_languages() {
        assert_eq!(
            table_copied_notice(TableCopyKind::Tsv, 14, 7, Locale::Ja),
            "TSV をコピーしました · 14 行 × 7 列"
        );
        assert_eq!(
            table_copied_notice(TableCopyKind::Markdown, 1, 2, Locale::En),
            "Copied Markdown · 1 row × 2 columns"
        );
    }

    fn wide_table() -> String {
        let header = (0..8).map(|i| format!("Column {i}")).collect::<Vec<_>>();
        let mut lines = vec![
            format!("| {} |", header.join(" | ")),
            format!("| {} |", ["---"; 8].join(" | ")),
        ];
        for row in 0..25 {
            let cells = (0..8)
                .map(|column| {
                    if column == 0 {
                        format!("Row {row}")
                    } else {
                        format!("acme/app value {row}-{column} with some extra words")
                    }
                })
                .collect::<Vec<_>>();
            lines.push(format!("| {} |", cells.join(" | ")));
        }
        lines.join("\n")
    }

    #[gpui::test]
    fn hovering_a_table_offers_copies_and_an_expanded_view_with_fixed_edges(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::shell::test_host::{open_fixture_project, open_window};
        use backend_protocol::{
            DisplayEntry, DisplayEntryKind, NormalizedEntry, NormalizedEntryType,
        };
        use gpui::{Modifiers, ScrollDelta, TouchPhase};

        let content = wide_table();
        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock.clone(), Default::default(), cx);
        let cx = &mut window_cx;
        // Tall enough for the inline table, while the dialog (at most
        // 1000px) still scrolls its 25 rows.
        cx.simulate_resize(size(px(1200.0), px(1500.0)));
        let project = open_fixture_project(&shell, cx);
        let draw = |cx: &mut gpui::VisualTestContext| {
            for _ in 0..6 {
                let tick = Duration::from_millis(50);
                clock.advance(tick);
                cx.executor().advance_clock(tick);
                cx.update(|_, cx| {
                    shell.update(cx, |shell, cx| {
                        if let Some(feed) = shell.feed.take() {
                            shell.apply_ui_feed(feed, cx);
                        }
                    })
                });
                cx.run_until_parked();
            }
        };
        let (task_id, tab) = cx.update(|_, cx| {
            shell.update(cx, |shell, cx| {
                let task = crate::shell::session::optimistic_new_task_row(
                    TabId(Uuid::new_v4()),
                    project,
                    "Registry status".into(),
                    shell.utc_now(),
                );
                shell.api.publish_tasks(vec![task.clone()]);
                let feed = shell.feed.take().unwrap();
                shell.apply_ui_feed(feed, cx);
                shell.open_session(task.id, task.title.clone(), cx);
                (
                    task.id,
                    shell.active_surface_tab().expect("a session tab").id,
                )
            })
        });
        draw(cx);
        let mut run = crate::shell::tests::run_fixture(
            51,
            backend_protocol::RunStatus::Completed,
            1_700_000_000,
        );
        run.task_id = task_id;
        let run_id = run.id;
        let entry = |key: &str, index: usize, entry_type, content: &str| DisplayEntry {
            key: key.into(),
            run_id,
            source_index: index,
            kind: DisplayEntryKind::Normalized(Box::new(NormalizedEntry {
                timestamp: None,
                entry_type,
                content: content.into(),
                metadata: None,
            }))
            .into(),
            wire: serde_json::Value::Null.into(),
        };
        let entries = vec![
            entry(
                "prompt",
                0,
                NormalizedEntryType::UserMessage,
                "Put the status in a table",
            ),
            entry("table", 1, NormalizedEntryType::AssistantMessage, &content),
        ];
        cx.update(|_, cx| {
            let api = shell.read(cx).api.clone();
            api.publish_task_runs(task_id, vec![run]);
            api.publish_run_conversation(task_id, run_id, chrono::Utc::now(), entries);
        });
        draw(cx);
        let identity = format!("{run_id}-table-0");
        let table = cx
            .debug_bounds(Box::leak(
                format!("conversation-markdown-table-{identity}").into_boxed_str(),
            ))
            .expect("the table is drawn");
        let pill = format!("table-actions-{identity}");
        let pill: &'static str = Box::leak(pill.into_boxed_str());
        assert!(
            cx.debug_bounds(pill).is_none(),
            "the pill waits for a hover"
        );

        // The table runs past the composer; hover a corner left in view.
        let inside = point(table.left() + px(24.0), table.top() + px(24.0));
        cx.simulate_mouse_move(inside, None, Modifiers::none());
        draw(cx);
        let hovered = cx.update(|_, cx| shell.read(cx).conversation_views.hovered_tables.clone());
        let pill_bounds = cx
            .debug_bounds(pill)
            .unwrap_or_else(|| panic!("hovering shows the pill; hovered: {hovered:?}"));
        assert!(
            pill_bounds.bottom() <= table.top(),
            "the pill sits above the table, over no cell: {pill_bounds:?} vs {table:?}"
        );
        assert!((pill_bounds.right() - table.right()).abs() <= px(1.0));

        // A slow move crosses the visible gap before reaching the buttons.
        let gap = point(
            pill_bounds.center().x,
            table.top() - px(TABLE_PILL_GAP / 2.0),
        );
        cx.simulate_mouse_move(gap, None, Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds(pill).is_some());
        cx.simulate_mouse_move(pill_bounds.center(), None, Modifiers::none());
        draw(cx);
        assert!(cx.debug_bounds(pill).is_some());

        let tsv: &'static str = Box::leak(format!("table-copy-tsv-{identity}").into_boxed_str());
        let tsv_bounds = cx.debug_bounds(tsv).unwrap();
        cx.simulate_click(tsv_bounds.center(), Modifiers::none());
        draw(cx);
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap();
        assert!(copied.starts_with("Column 0\tColumn 1\t"), "{copied}");
        assert_eq!(copied.lines().count(), 26);
        assert!(
            cx.debug_bounds(Box::leak(
                format!("table-copied-{identity}").into_boxed_str()
            ))
            .is_some(),
            "a finished copy says so"
        );
        assert!(cx.update(|_, cx| {
            shell
                .read(cx)
                .table_copied(tab, &identity)
                .is_some_and(|kind| kind == TableCopyKind::Tsv)
        }));

        let markdown: &'static str =
            Box::leak(format!("table-copy-markdown-{identity}").into_boxed_str());
        let markdown_bounds = cx.debug_bounds(markdown).unwrap();
        cx.simulate_click(markdown_bounds.center(), Modifiers::none());
        draw(cx);
        let copied = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap();
        assert!(copied.starts_with("| Column 0 | Column 1 |"), "{copied}");

        let expand: &'static str = Box::leak(format!("table-expand-{identity}").into_boxed_str());
        let expand_bounds = cx.debug_bounds(expand).unwrap();
        cx.simulate_click(expand_bounds.center(), Modifiers::none());
        draw(cx);
        assert!(
            cx.debug_bounds("table-modal").is_some(),
            "expand opens the dialog"
        );
        let header_before = cx.debug_bounds("table-modal-header-1").unwrap();
        let label_before = cx.debug_bounds("table-modal-row-label-1").unwrap();
        let body = cx.debug_bounds("table-modal-body").unwrap();

        // Scroll on each axis independently.
        for delta in [point(px(-300.0), px(0.0)), point(px(0.0), px(-60.0))] {
            cx.simulate_event(ScrollEvent {
                position: body.center(),
                delta: ScrollDelta::Pixels(delta),
                modifiers: Modifiers::none(),
                touch_phase: TouchPhase::Moved,
                ..Default::default()
            });
            draw(cx);
        }
        let offset = cx.update(|_, cx| {
            let shell = shell.read(cx);
            let (_, modal) = shell.conversation_views.table_modal.as_ref().unwrap();
            modal.read(cx).scroll.offset()
        });
        assert!(offset.x < px(0.0) && offset.y < px(0.0), "{offset:?}");
        let header_after = cx.debug_bounds("table-modal-header-1").unwrap();
        let label_after = cx.debug_bounds("table-modal-row-label-1").unwrap();
        assert_eq!(
            header_after.top(),
            header_before.top(),
            "the header row stays"
        );
        assert_eq!(header_after.left(), header_before.left() + offset.x);
        assert_eq!(
            label_after.left(),
            label_before.left(),
            "the first column stays"
        );
        assert_eq!(label_after.top(), label_before.top() + offset.y);

        // A diagonal gesture past both limits must leave the last row and
        // column flush with the body, even with macOS rubber-banding enabled.
        cx.update(|_, cx| cx.set_elastic_scrolling(true));
        cx.simulate_event(ScrollEvent {
            position: body.center(),
            delta: ScrollDelta::Pixels(point(px(-5000.0), px(-5000.0))),
            modifiers: Modifiers::none(),
            touch_phase: TouchPhase::Moved,
            ..Default::default()
        });
        draw(cx);
        let cells = cx.debug_bounds("table-modal-cells").unwrap();
        assert_eq!(cells.bottom(), body.bottom());
        assert_eq!(cells.right(), body.right());
        let last = cx.debug_bounds("table-modal-row-label-25").unwrap();
        assert_eq!(last.bottom(), cells.bottom());
        let last = cx.debug_bounds("table-modal-header-7").unwrap();
        assert_eq!(last.right(), cells.right());

        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("table-modal").is_none(), "Esc closes it");
        assert!(cx.update(|_, cx| shell.read(cx).conversation_views.table_modal.is_none()));
    }
}
