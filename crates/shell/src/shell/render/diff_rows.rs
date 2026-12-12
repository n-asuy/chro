use super::*;
use crate::diff_model::{
    diff_hunk_rows, pair_diff_rows, DiffHunkRow, DiffLine, DiffLineKind, DiffRenderPolicy,
    RenderedDiff,
};

#[derive(Clone)]
enum VisibleDiffRow {
    Gap { start: usize, end: usize },
    Unified(DiffLine),
    Split(Option<DiffLine>, Option<DiffLine>),
}

impl ChroShell {
    pub(super) fn virtual_diff_body(
        &self,
        scope: backend_protocol::GitScope,
        path: &str,
        model: Arc<RenderedDiff>,
        split: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let DiffRenderPolicy::Inline(lines) = &model.policy else {
            return div().into_any_element();
        };
        let expanded = self
            .expanded_diff_context
            .iter()
            .filter(|(candidate_scope, candidate_path, _)| {
                *candidate_scope == scope && candidate_path == path
            })
            .map(|(_, _, start)| *start)
            .collect();
        let hunks = diff_hunk_rows(lines, &expanded);
        let mut rows = Vec::new();
        let mut pending = Vec::new();
        let flush = |pending: &mut Vec<DiffLine>, rows: &mut Vec<VisibleDiffRow>| {
            if split {
                rows.extend(
                    pair_diff_rows(pending)
                        .into_iter()
                        .map(|(old, new)| VisibleDiffRow::Split(old, new)),
                );
            } else {
                rows.extend(pending.drain(..).map(VisibleDiffRow::Unified));
            }
            pending.clear();
        };
        for row in hunks {
            match row {
                DiffHunkRow::Line(index) => pending.push(lines[index].clone()),
                DiffHunkRow::Gap { start, end } => {
                    flush(&mut pending, &mut rows);
                    rows.push(VisibleDiffRow::Gap { start, end });
                }
            }
        }
        flush(&mut pending, &mut rows);
        let height = (rows.len() as f32 * 20.0).clamp(20.0, 400.0);
        let width = (lines
            .iter()
            .map(|line| line.text.chars().count())
            .max()
            .unwrap_or(0) as f32
            * 6.7
            + 110.0)
            * if split { 2.0 } else { 1.0 };
        let state = {
            let mut states = self.diff_line_list_states.borrow_mut();
            let state = states
                .entry((scope, path.to_string()))
                .or_insert_with(|| ListState::new(rows.len(), ListAlignment::Top, px(80.0)));
            if state.item_count() != rows.len() {
                state.reset(rows.len());
            }
            state.clone()
        };
        let shell = cx.weak_entity();
        let path = path.to_string();
        div()
            .id(SharedString::from(format!(
                "diff-body-{}-{path}",
                review_scope_key(scope)
            )))
            .w_full()
            .horizontal_scroll()
            .border_t_1()
            .border_color(p::card_border())
            .child(
                div()
                    .min_w(px(width))
                    .w_full()
                    .h(px(height))
                    .font_family(p::MONO_FONT)
                    .text_size(px(11.0))
                    .line_height(px(20.0))
                    .child(
                        list(state, move |index, _, cx| {
                            shell
                                .update(cx, |shell, cx| match &rows[index] {
                                    VisibleDiffRow::Gap { start, end } => {
                                        let start = *start;
                                        let path = path.clone();
                                        div()
                                            .id(SharedString::from(format!(
                                                "diff-context-{}-{path}-{start}",
                                                review_scope_key(scope)
                                            )))
                                            .h(px(20.0))
                                            .w_full()
                                            .px(px(12.0))
                                            .bg(p::hover())
                                            .text_color(p::blue())
                                            .cursor_pointer()
                                            .on_click(cx.surface_listener(
                                                move |shell, event: &ClickEvent, _, cx| {
                                                    if event.standard_click() {
                                                        shell.expanded_diff_context.insert((
                                                            scope,
                                                            path.clone(),
                                                            start,
                                                        ));
                                                        cx.notify();
                                                    }
                                                },
                                            ))
                                            .document_child(
                                                shell
                                                    .text(T::DiffExpandContext)
                                                    .replace("{count}", &(end - start).to_string()),
                                            )
                                            .into_any_element()
                                    }
                                    VisibleDiffRow::Unified(line) => {
                                        shell.diff_text_row(Some(line), None, &model, false)
                                    }
                                    VisibleDiffRow::Split(old, new) => shell.diff_text_row(
                                        old.as_ref(),
                                        new.as_ref(),
                                        &model,
                                        true,
                                    ),
                                })
                                .unwrap_or_else(|_| div().into_any_element())
                        })
                        .size_full(),
                    ),
            )
            .into_any_element()
    }

    fn diff_text_row(
        &self,
        old: Option<&DiffLine>,
        new: Option<&DiffLine>,
        model: &RenderedDiff,
        split: bool,
    ) -> AnyElement {
        let cell = |line: Option<&DiffLine>, old_side: bool| {
            let (number, marker, background, spans) = if let Some(line) = line {
                let number = if old_side {
                    line.old_line
                } else {
                    line.new_line
                };
                let marker = match line.kind {
                    DiffLineKind::Addition => "+",
                    DiffLineKind::Deletion => "−",
                    _ => " ",
                };
                let background = match line.kind {
                    DiffLineKind::Addition => p::success_alpha(0.11),
                    DiffLineKind::Deletion => p::error_bg(),
                    _ => p::card_bg(),
                };
                let spans = number.and_then(|number| {
                    if old_side {
                        model.old_syntax.get(number - 1)
                    } else {
                        model.new_syntax.get(number - 1)
                    }
                });
                (number, marker, background, spans)
            } else {
                (None, " ", p::hover(), None)
            };
            let text = line.map(|line| line.text.as_str()).unwrap_or_default();
            let runs = spans
                .into_iter()
                .flatten()
                .map(|span| {
                    (
                        span.range.clone(),
                        HighlightStyle {
                            color: Some(p::hex(span.color).into()),
                            ..Default::default()
                        },
                    )
                })
                .collect();
            div()
                .flex_1()
                .min_w_0()
                .h(px(20.0))
                .flex()
                .bg(background)
                .document_child(
                    div()
                        .w(px(42.0))
                        .flex_none()
                        .pr(px(7.0))
                        .text_right()
                        .text_color(p::muted())
                        .document_child(number.map(|n| n.to_string()).unwrap_or_default()),
                )
                .document_child(
                    div()
                        .w(px(18.0))
                        .flex_none()
                        .text_center()
                        .document_child(marker),
                )
                .document_child(
                    div()
                        .whitespace_nowrap()
                        .document_child(crate::document_selection::highlighted_text(text, runs)),
                )
        };
        if split {
            div()
                .h(px(20.0))
                .flex()
                .document_child(cell(old, true))
                .document_child(div().w(px(1.0)).bg(p::card_border()))
                .document_child(cell(new, false))
                .into_any_element()
        } else {
            let line = old.or(new);
            let old_side = line.is_some_and(|line| line.kind == DiffLineKind::Deletion);
            cell(line, old_side).into_any_element()
        }
    }
}
