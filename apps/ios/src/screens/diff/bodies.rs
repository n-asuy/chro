//! A changed file's body: code as hunks, unified or side by side, scrolling
//! sideways instead of wrapping; prose as the whole document with additions and
//! deletions tinted in place.
use crate::services::diff::{self, WordChanges};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::code_palette::CodePalette;
use domain_rules::line_diff::{diff_lines, pair_diff_rows, DiffLine, DiffLineKind};
use gpui::{
    div, prelude::*, px, AnyElement, App, HighlightStyle, Hsla, IntoElement, SharedString,
    StyledText,
};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffLayout {
    Unified,
    Split,
}

/// The code face (`.code`): 11.5pt on a 1.75 line, a 34pt line-number column.
const CODE_SIZE: f32 = 11.5;
const LINE_HEIGHT: f32 = 20.;
const NUMBER_COLUMN: f32 = 34.;

/// What a body says in place of a diff past the size cap.
const TOO_LARGE: &str = "Content omitted due to file size.";

/// `.code`: a code file's hunks, one line number per row (the old one for a
/// deletion), the words that changed within a replaced line marked.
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
                let words = WordChanges::of(&hunk.lines);
                column = column.child(hunk_header(&hunk.header, cx));
                for line in &hunk.lines {
                    let number = match line.kind {
                        DiffLineKind::Deletion => line.old_line,
                        _ => line.new_line,
                    };
                    column = column.child(code_row(path, line, number, &words, &code, cx));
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
                    let words = WordChanges::of(&hunk.lines);
                    column = column.child(hunk_header(&hunk.header, cx));
                    for (old, new) in pair_diff_rows(&hunk.lines) {
                        let line = if old_side { old } else { new };
                        column = column.child(match line {
                            Some(line) => {
                                let number = if old_side {
                                    line.old_line
                                } else {
                                    line.new_line
                                };
                                code_row(path, &line, number, &words, &code, cx).into_any_element()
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

/// `.hunk`: the range line, set in past the numbers.
fn hunk_header(header: &str, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .h(px(LINE_HEIGHT))
        .bg(p.bg90)
        .pl(px(NUMBER_COLUMN + 8.))
        .pr(px(10.))
        .whitespace_nowrap()
        .text_style(TextStyle::new(CODE_SIZE).mono())
        .text_color(p.t400)
        .child(header.to_owned())
}

/// A row of `.code`: the line number, the +/- marker and the highlighted text.
fn code_row(
    path: &str,
    line: &DiffLine,
    number: Option<usize>,
    words: &WordChanges,
    code: &CodePalette,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    let (tint, number_color, word) = match line.kind {
        DiffLineKind::Addition => (code.added_line, code.added_number, code.added_word),
        DiffLineKind::Deletion => (code.removed_line, code.removed_number, code.removed_word),
        DiffLineKind::Context => (p.bg, p.t400, p.bg),
    };
    let marker = match line.kind {
        DiffLineKind::Addition => "+",
        DiffLineKind::Deletion => "-",
        DiffLineKind::Context => " ",
    };
    let mut text = highlighted_code(marker, &line.text, path, code);
    if let Some(span) = words.span(line) {
        text = text.with_background(span.start + marker.len()..span.end + marker.len(), word);
    }
    div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .h(px(LINE_HEIGHT))
        .bg(tint)
        .whitespace_nowrap()
        .text_style(TextStyle::new(CODE_SIZE).mono())
        .child(
            div()
                .flex_none()
                .w(px(NUMBER_COLUMN))
                .pr(px(8.))
                .flex()
                .justify_end()
                .text_color(number_color)
                .child(number.map(|n| n.to_string()).unwrap_or_default()),
        )
        .child(div().pr(px(10.)).text_color(p.fg).child(text.into_styled()))
}

/// A line's text with its tokens coloured and, optionally, one range marked.
struct CodeLine {
    content: SharedString,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
}

impl CodeLine {
    /// Marks `range` with `color` behind the tokens it covers.
    fn with_background(mut self, range: Range<usize>, color: Hsla) -> Self {
        let mut split = Vec::with_capacity(self.highlights.len() + 2);
        let mut cursor = 0;
        let marked = HighlightStyle {
            background_color: Some(color),
            ..Default::default()
        };
        // StyledText wants sorted, disjoint runs: cut each token at the range's edges.
        let push = |r: Range<usize>, style: HighlightStyle, split: &mut Vec<_>| {
            if r.is_empty() {
                return;
            }
            let inside = r.start.max(range.start)..r.end.min(range.end);
            if inside.is_empty() {
                split.push((r, style));
                return;
            }
            split.push((r.start..inside.start, style));
            split.push((inside.clone(), style.highlight(marked)));
            split.push((inside.end..r.end, style));
        };
        for (r, style) in std::mem::take(&mut self.highlights) {
            push(cursor..r.start, HighlightStyle::default(), &mut split);
            cursor = r.end;
            push(r, style, &mut split);
        }
        push(
            cursor..self.content.len(),
            HighlightStyle::default(),
            &mut split,
        );
        split.retain(|(r, style)| !r.is_empty() && *style != HighlightStyle::default());
        self.highlights = split;
        self
    }

    fn into_styled(self) -> StyledText {
        StyledText::new(self.content).with_highlights(self.highlights)
    }
}

/// The marker in the foreground colour, then the line's tokens in theirs.
fn highlighted_code(marker: &str, text: &str, path: &str, code: &CodePalette) -> CodeLine {
    let offset = marker.len();
    CodeLine {
        content: SharedString::from(format!("{marker}{text}")),
        highlights: diff::tokenize(text, path)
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
            .collect(),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn color(hue: f32) -> Hsla {
        gpui::hsla(hue, 0.5, 0.5, 1.)
    }

    #[test]
    fn a_marked_range_splits_the_tokens_it_crosses_and_marks_plain_text_too() {
        let keyword = HighlightStyle {
            color: Some(color(0.1)),
            ..Default::default()
        };
        let line = CodeLine {
            content: "-let x = y".into(),
            highlights: vec![(1..4, keyword)],
        };
        let marked = line.with_background(2..6, color(0.5));
        let background = |style: HighlightStyle| style.background_color;
        let runs: Vec<_> = marked
            .highlights
            .iter()
            .map(|(range, style)| (range.clone(), style.color, background(*style)))
            .collect();
        assert_eq!(
            runs,
            [
                (1..2, Some(color(0.1)), None),
                (2..4, Some(color(0.1)), Some(color(0.5))),
                (4..6, None, Some(color(0.5))),
            ]
        );
    }
}
