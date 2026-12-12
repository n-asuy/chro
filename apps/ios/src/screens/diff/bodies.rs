//! A changed file's body: code as hunks, unified or side by side, scrolling
//! sideways instead of wrapping; prose as the whole document with additions and
//! deletions tinted in place.
use crate::services::diff;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::code_palette::CodePalette;
use domain_rules::line_diff::{diff_lines, pair_diff_rows, DiffLine, DiffLineKind};
use gpui::{
    div, prelude::*, px, AnyElement, App, HighlightStyle, IntoElement, SharedString, StyledText,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLayout {
    Unified,
    Split,
}

/// The code face (`.dl`): 12pt on a 1.6 line, a 34pt line-number column.
const CODE_SIZE: f32 = 12.;
const LINE_HEIGHT: f32 = 19.;
const NUMBER_COLUMN: f32 = 34.;

/// What a body says in place of a diff past the size cap.
const TOO_LARGE: &str = "Content omitted due to file size.";

/// `.dtable`: a code file's hunks with line numbers on the left.
pub fn code_diff(path: &str, old: &str, new: &str, layout: DiffLayout, cx: &App) -> AnyElement {
    let Some(hunks) = diff::hunks(old, new) else {
        return super::note(TOO_LARGE, false, cx).into_any_element();
    };
    let code = CodePalette::current(cx);
    let p = cx.palette().clone();
    let id = SharedString::from(format!("code-diff:{path}"));
    match layout {
        DiffLayout::Unified => {
            let mut column = div().flex().flex_col().min_w_full();
            for hunk in &hunks {
                column = column.child(hunk_header(&hunk.header, 2, cx));
                for line in &hunk.lines {
                    column = column.child(code_row(
                        path,
                        line,
                        &[line.old_line, line.new_line],
                        false,
                        &code,
                        cx,
                    ));
                }
            }
            div()
                .id(id)
                .w_full()
                .overflow_x_scroll()
                .child(column)
                .into_any_element()
        }
        DiffLayout::Split => {
            let side = |old_side: bool, suffix: &str| {
                let mut column = div().flex().flex_col().min_w_full();
                for hunk in &hunks {
                    column = column.child(hunk_header(&hunk.header, 1, cx));
                    for (old, new) in pair_diff_rows(&hunk.lines) {
                        let line = if old_side { old } else { new };
                        column = column.child(match line {
                            Some(line) => {
                                let number = if old_side {
                                    line.old_line
                                } else {
                                    line.new_line
                                };
                                code_row(path, &line, &[number], true, &code, cx).into_any_element()
                            }
                            // The other side changed this row: blank, so both sides line up.
                            None => div()
                                .w_full()
                                .h(px(LINE_HEIGHT))
                                .bg(p.bg)
                                .into_any_element(),
                        });
                    }
                }
                div()
                    .id(SharedString::from(format!("{id}:{suffix}")))
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(column)
            };
            div()
                .flex()
                .flex_row()
                .items_start()
                .w_full()
                .child(side(true, "old"))
                .child(div().w(px(1.5)).self_stretch().bg(p.border))
                .child(side(false, "new"))
                .into_any_element()
        }
    }
}

fn hunk_header(header: &str, number_columns: usize, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .h(px(LINE_HEIGHT))
        .bg(p.bg90)
        .text_style(TextStyle::new(CODE_SIZE).mono())
        .text_color(p.t300)
        .child(
            div()
                .flex_none()
                .w(px(NUMBER_COLUMN * number_columns as f32)),
        )
        .child(
            div()
                .flex_none()
                .pl(px(4.))
                .pr(px(10.))
                .whitespace_nowrap()
                .child(header.to_owned()),
        )
}

/// `.dl`: line numbers, the +/- marker and the highlighted text.
fn code_row(
    path: &str,
    line: &DiffLine,
    numbers: &[Option<usize>],
    dims_context_number: bool,
    code: &CodePalette,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    let (line_tint, number_tint) = match line.kind {
        DiffLineKind::Addition => (Some(code.added_line), Some(code.added_number)),
        DiffLineKind::Deletion => (Some(code.removed_line), Some(code.removed_number)),
        DiffLineKind::Context => (None, None),
    };
    let marker = match line.kind {
        DiffLineKind::Addition => "+",
        DiffLineKind::Deletion => "-",
        DiffLineKind::Context => " ",
    };
    let mut row = div()
        .flex()
        .flex_row()
        .w_full()
        .h(px(LINE_HEIGHT))
        .bg(if line.kind == DiffLineKind::Context {
            p.bg90
        } else {
            p.bg
        })
        .text_style(TextStyle::new(CODE_SIZE).mono());
    for number in numbers {
        row = row.child(
            div()
                .flex_none()
                .w(px(NUMBER_COLUMN))
                .h_full()
                .pr(px(6.))
                .flex()
                .items_center()
                .justify_end()
                .when_some(number_tint, |n, tint| n.bg(tint))
                .text_color(p.t300)
                .when(
                    dims_context_number && line.kind == DiffLineKind::Context,
                    |n| n.opacity(0.5),
                )
                .child(number.map(|n| n.to_string()).unwrap_or_default()),
        );
    }
    row.child(
        div()
            .flex_1()
            .h_full()
            .pl(px(4.))
            .pr(px(10.))
            .flex()
            .items_center()
            .whitespace_nowrap()
            .when_some(line_tint, |t, tint| t.bg(tint))
            .text_color(p.fg)
            .child(highlighted_code(marker, &line.text, path, code)),
    )
}

/// The marker in the foreground colour, then the line's tokens in theirs.
pub fn highlighted_code(marker: &str, text: &str, path: &str, code: &CodePalette) -> StyledText {
    let content = format!("{marker}{text}");
    let offset = marker.len();
    let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = diff::tokenize(text, path)
        .into_iter()
        .map(|token| {
            (
                token.range.start + offset..token.range.end + offset,
                HighlightStyle {
                    color: Some(code.syntax(token.kind)),
                    ..Default::default()
                },
            )
        })
        .collect();
    StyledText::new(SharedString::from(content)).with_highlights(highlights)
}

/// The document diff of prose files: every line, numbered, additions and
/// deletions tinted in place; Split puts the base on the left.
pub fn prose_diff(old: &str, new: &str, layout: DiffLayout, cx: &App) -> AnyElement {
    let Some(rows) = diff_lines(old, new) else {
        return super::note(TOO_LARGE, false, cx).into_any_element();
    };
    let p = cx.palette().clone();
    let code = CodePalette::current(cx);
    let column = |rows: Vec<DiffLine>, number: fn(&DiffLine) -> Option<usize>| -> AnyElement {
        div()
            .flex()
            .flex_col()
            .py(px(8.))
            .children(rows.into_iter().map(|row| {
                let tint = match row.kind {
                    DiffLineKind::Addition => Some(code.added_line),
                    DiffLineKind::Deletion => Some(code.removed_line),
                    DiffLineKind::Context => None,
                };
                div()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .px(px(14.))
                    .when_some(tint, |r, tint| r.bg(tint))
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(26.))
                            .text_style(TextStyle::new(12.))
                            .text_color(p.t400)
                            .child(number(&row).map(|n| n.to_string()).unwrap_or_default()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_style(TextStyle::new(14.).line_height(1.6))
                            .text_color(p.fg)
                            .child(if row.text.is_empty() {
                                " ".to_owned()
                            } else {
                                row.text
                            }),
                    )
            }))
            .into_any_element()
    };
    match layout {
        DiffLayout::Unified => column(rows, |r| {
            if r.kind == DiffLineKind::Deletion {
                r.old_line
            } else {
                r.new_line
            }
        }),
        DiffLayout::Split => {
            let old_rows = rows
                .iter()
                .filter(|r| r.kind != DiffLineKind::Addition)
                .cloned()
                .collect();
            let new_rows = rows
                .into_iter()
                .filter(|r| r.kind != DiffLineKind::Deletion)
                .collect();
            div()
                .flex()
                .flex_row()
                .items_start()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(column(old_rows, |r| r.old_line)),
                )
                .child(div().w(px(1.5)).self_stretch().bg(p.border))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(column(new_rows, |r| r.new_line)),
                )
                .into_any_element()
        }
    }
}
