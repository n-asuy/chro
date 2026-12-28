use super::*;
use crate::diff_model::{
    diff_hunk_rows, pair_diff_rows, DiffHunkRow, DiffLine, DiffLineKind, DiffRenderPolicy,
    RenderedDiff,
};
use crate::shell::review_comments::{CommentAnchor, DiffSide, ReviewComment};

const ROW_HEIGHT: f32 = 20.0;
/// A file's diff body grows with its lines up to this height, then scrolls.
const MAX_LINES_HEIGHT: f32 = 400.0;
const COMPOSER_ESTIMATE: f32 = 132.0;
const SPLIT_MIN_WIDTH: f32 = 760.0;
const UNIFIED_CARD_MAX_WIDTH: f32 = 640.0;

/// One row of a file's diff body. Line rows hold indices into the file's
/// diff lines; comment rows follow the line they end on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum VisibleDiffRow {
    Gap {
        start: usize,
        end: usize,
    },
    Unified(usize),
    Split(Option<usize>, Option<usize>),
    Comment {
        index: usize,
        id: u64,
        side: DiffSide,
        revision: u64,
    },
    Composer {
        side: DiffSide,
        editing: Option<u64>,
    },
}

/// A file diff's virtual list and the rows it was last given, so a change
/// re-measures only the rows that changed and keeps the scroll position.
pub(in crate::shell) struct DiffRowsState {
    list: ListState,
    rows: Vec<VisibleDiffRow>,
}

impl DiffRowsState {
    fn new(rows: Vec<VisibleDiffRow>) -> Self {
        Self {
            list: ListState::new(rows.len(), ListAlignment::Top, px(80.0)),
            rows,
        }
    }

    fn update(&mut self, rows: &[VisibleDiffRow]) -> ListState {
        let (range, count) = changed_rows(&self.rows, rows);
        if !range.is_empty() || count > 0 {
            self.list.splice(range, count);
            self.rows = rows.to_vec();
        }
        self.list.clone()
    }
}

/// The span of `old` that `new` replaced, and how many rows replaced it.
fn changed_rows(old: &[VisibleDiffRow], new: &[VisibleDiffRow]) -> (std::ops::Range<usize>, usize) {
    let prefix = old
        .iter()
        .zip(new)
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    (prefix..old.len() - suffix, new.len() - prefix - suffix)
}

/// The line rows of a file diff: hunks with collapsed context between
/// them, paired old/new in split view.
fn line_rows(lines: &[DiffLine], expanded: &HashSet<usize>, split: bool) -> Vec<VisibleDiffRow> {
    let mut rows = Vec::new();
    let mut pending = Vec::new();
    let flush = |pending: &mut Vec<usize>, rows: &mut Vec<VisibleDiffRow>| {
        if split {
            let chunk = pending
                .iter()
                .map(|&index| lines[index].clone())
                .collect::<Vec<_>>();
            // Pairing keeps each side's order, so each side's cells take the
            // chunk's lines of that side in turn.
            let mut old = pending
                .iter()
                .copied()
                .filter(|&index| lines[index].old_line.is_some());
            let mut new = pending
                .iter()
                .copied()
                .filter(|&index| lines[index].new_line.is_some());
            rows.extend(pair_diff_rows(&chunk).into_iter().map(|(left, right)| {
                VisibleDiffRow::Split(
                    left.and_then(|_| old.next()),
                    right.and_then(|_| new.next()),
                )
            }));
        } else {
            rows.extend(pending.iter().copied().map(VisibleDiffRow::Unified));
        }
        pending.clear();
    };
    for row in diff_hunk_rows(lines, expanded) {
        match row {
            DiffHunkRow::Line(index) => pending.push(index),
            DiffHunkRow::Gap { start, end } => {
                flush(&mut pending, &mut rows);
                rows.push(VisibleDiffRow::Gap { start, end });
            }
        }
    }
    flush(&mut pending, &mut rows);
    rows
}

/// Whether a card for `anchor` belongs under `row`.
fn row_ends(row: &VisibleDiffRow, lines: &[DiffLine], anchor: &CommentAnchor) -> bool {
    let ends = |index: Option<usize>| index.is_some_and(|index| anchor.ends_at(&lines[index]));
    match row {
        VisibleDiffRow::Unified(index) => ends(Some(*index)),
        VisibleDiffRow::Split(old, new) => match anchor.side() {
            DiffSide::Old => ends(*old),
            _ => ends(*new),
        },
        _ => false,
    }
}

/// `rows` with each draft card, and the open comment box, under the line
/// it ends on. In split view a card sits in its side's column.
fn with_review_rows(
    rows: Vec<VisibleDiffRow>,
    lines: &[DiffLine],
    comments: &[ReviewComment],
    composer: Option<(&CommentAnchor, Option<u64>)>,
    split: bool,
) -> Vec<VisibleDiffRow> {
    if comments.is_empty() && composer.is_none() {
        return rows;
    }
    let side = |anchor: &CommentAnchor| if split { anchor.side() } else { DiffSide::Both };
    let mut out = Vec::with_capacity(rows.len() + comments.len() + 1);
    for row in rows {
        let attached = comments
            .iter()
            .enumerate()
            .filter(|(_, comment)| row_ends(&row, lines, &comment.anchor))
            .map(|(index, comment)| match composer {
                Some((anchor, Some(editing))) if editing == comment.id => {
                    VisibleDiffRow::Composer {
                        side: side(anchor),
                        editing: Some(editing),
                    }
                }
                _ => VisibleDiffRow::Comment {
                    index,
                    id: comment.id,
                    side: side(&comment.anchor),
                    revision: stable_text_hash(&comment.body),
                },
            })
            .collect::<Vec<_>>();
        let new_composer = composer
            .filter(|(anchor, editing)| editing.is_none() && row_ends(&row, lines, anchor))
            .map(|(anchor, _)| VisibleDiffRow::Composer {
                side: side(anchor),
                editing: None,
            });
        out.push(row);
        out.extend(attached);
        out.extend(new_composer);
    }
    out
}

/// Lines `text` takes when wrapped at `columns`, counting a wide (CJK)
/// character as two columns.
fn wrapped_lines(text: &str, columns: usize) -> usize {
    text.lines()
        .map(|line| {
            let width = line
                .chars()
                .map(|character| if character.is_ascii() { 1 } else { 2 })
                .sum::<usize>();
            width.div_ceil(columns.max(1)).max(1)
        })
        .sum::<usize>()
        .max(1)
}

/// A draft card's or the comment box's height before the list measures it,
/// so the file body opens tall enough to show it.
fn estimated_height(row: &VisibleDiffRow, comments: &[ReviewComment], split: bool) -> f32 {
    let columns = if split { 44 } else { 96 };
    match row {
        VisibleDiffRow::Comment { id, .. } => {
            if comments.iter().any(|c| c.id == *id && c.is_finding()) {
                return 82.;
            }
            let lines = comments
                .iter()
                .find(|comment| comment.id == *id)
                .map_or(1, |comment| wrapped_lines(&comment.body, columns));
            64.0 + 19.0 * (lines - 1) as f32
        }
        VisibleDiffRow::Composer { .. } => COMPOSER_ESTIMATE,
        _ => ROW_HEIGHT,
    }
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
        let comments = self.review_drafts.file_comments(scope, path);
        let mut expanded: HashSet<_> = self
            .expanded_diff_context
            .iter()
            .filter(|(candidate_scope, candidate_path, _)| {
                *candidate_scope == scope && candidate_path == path
            })
            .map(|(_, _, start)| *start)
            .collect();
        if !comments.is_empty() {
            for row in diff_hunk_rows(lines, &expanded) {
                if let DiffHunkRow::Gap { start, end } = row {
                    if comments
                        .iter()
                        .any(|c| lines[start..end].iter().any(|l| c.anchor.ends_at(l)))
                    {
                        expanded.insert(start);
                    }
                }
            }
        }
        let composer = self
            .review_composer
            .as_ref()
            .filter(|composer| composer.is_on(scope, path))
            .map(|composer| (&composer.anchor, composer.editing));
        let rows = with_review_rows(
            line_rows(lines, &expanded, split),
            lines,
            &comments,
            composer,
            split,
        );
        let line_height = rows
            .iter()
            .filter(|row| {
                !matches!(
                    row,
                    VisibleDiffRow::Comment { .. } | VisibleDiffRow::Composer { .. }
                )
            })
            .count() as f32
            * ROW_HEIGHT;
        let review_height = rows
            .iter()
            .filter(|row| {
                matches!(
                    row,
                    VisibleDiffRow::Comment { .. } | VisibleDiffRow::Composer { .. }
                )
            })
            .map(|row| estimated_height(row, &comments, split))
            .sum::<f32>();
        let height = line_height.clamp(ROW_HEIGHT, MAX_LINES_HEIGHT) + review_height;
        // Unified rows scroll sideways to the longest line. Split columns
        // share the visible width and clip their long lines, so both sides
        // stay in view, down to a floor where code is still readable.
        let width = if split {
            SPLIT_MIN_WIDTH
        } else {
            lines
                .iter()
                .map(|line| line.text.chars().count())
                .max()
                .unwrap_or(0) as f32
                * 6.7
                + 110.0
        };
        let state = self
            .diff_line_list_states
            .borrow_mut()
            .entry((scope, path.to_string()))
            .or_insert_with(|| DiffRowsState::new(rows.clone()))
            .update(&rows);
        let mut reveal = self.review_drafts.reveal.borrow_mut();
        if let Some((target, id)) = *reveal {
            if scope == target {
                if let Some(index) = rows.iter().position(
                    |row| matches!(row, VisibleDiffRow::Comment { id: found, .. } if *found == id),
                ) {
                    state.scroll_to(ListOffset {
                        item_ix: index.saturating_sub(2),
                        offset_in_item: px(0.),
                    });
                    *reveal = None;
                }
            }
        }
        let shell = cx.weak_entity();
        let path = path.to_string();
        let up_path = path.clone();
        let up_out_path = path.clone();
        div()
            .id(SharedString::from(format!(
                "diff-body-{}-{path}",
                review_scope_key(scope)
            )))
            .w_full()
            .horizontal_scroll()
            .border_t_1()
            .border_color(p::card_border())
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |shell, _event, window, cx| {
                    shell.finish_review_selection(scope, &up_path, window, cx)
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |shell, _event, window, cx| {
                    shell.finish_review_selection(scope, &up_out_path, window, cx)
                }),
            )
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
                                    VisibleDiffRow::Unified(line) => shell.diff_text_row(
                                        scope,
                                        &path,
                                        &model,
                                        (Some(*line), None),
                                        false,
                                        cx,
                                    ),
                                    VisibleDiffRow::Split(old, new) => shell.diff_text_row(
                                        scope,
                                        &path,
                                        &model,
                                        (*old, *new),
                                        true,
                                        cx,
                                    ),
                                    VisibleDiffRow::Comment { index, side, .. } => {
                                        let card = comments
                                            .get(*index)
                                            .map(|comment| {
                                                if comment.is_finding() {
                                                    shell.finding_card(scope, comment, true, cx)
                                                } else {
                                                    shell.review_comment_card(scope, comment, cx)
                                                }
                                            })
                                            .unwrap_or_else(|| div().into_any_element());
                                        review_row_slot(*side, split, card)
                                    }
                                    VisibleDiffRow::Composer { side, .. } => {
                                        review_row_slot(*side, split, shell.review_composer_box(cx))
                                    }
                                })
                                .unwrap_or_else(|_| div().into_any_element())
                        })
                        .size_full(),
                    ),
            )
            .into_any_element()
    }

    /// A unified row (`old` holds the line) or a split row of old and new.
    fn diff_text_row(
        &self,
        scope: backend_protocol::GitScope,
        path: &str,
        model: &RenderedDiff,
        (old, new): (Option<usize>, Option<usize>),
        split: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let DiffRenderPolicy::Inline(lines) = &model.policy else {
            return div().into_any_element();
        };
        let commentable = !self.is_edge();
        let comments = self.review_drafts.comments(scope);
        let selection = self
            .review_selection
            .as_ref()
            .filter(|selection| selection.scope == scope && selection.path == path);
        let composer = self
            .review_composer
            .as_ref()
            .filter(|composer| composer.is_on(scope, path));
        let cell = |index: Option<usize>, side: DiffSide| {
            let line = index.and_then(|index| lines.get(index));
            let (number, marker, background, spans) = if let Some(line) = line {
                let number = match side {
                    DiffSide::Old => line.old_line,
                    DiffSide::New => line.new_line,
                    DiffSide::Both if line.kind == DiffLineKind::Deletion => line.old_line,
                    DiffSide::Both => line.new_line,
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
                    if line.kind == DiffLineKind::Deletion || side == DiffSide::Old {
                        model.old_syntax.get(number - 1)
                    } else {
                        model.new_syntax.get(number - 1)
                    }
                });
                (number, marker, background, spans)
            } else {
                (None, " ", p::hover(), None)
            };
            let selected = match (index, line) {
                (Some(index), Some(line)) => {
                    selection.is_some_and(|selection| {
                        selection.side == side && selection.contains(index, line)
                    }) || composer.is_some_and(|composer| composer.anchor.covers(line, side))
                }
                _ => false,
            };
            let commented = line.is_some_and(|line| {
                comments
                    .iter()
                    .any(|comment| comment.path == path && comment.anchor.covers(line, side))
            });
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
            let gutter = div()
                .relative()
                .w(px(42.0))
                .flex_none()
                .pr(px(7.0))
                .text_right()
                .text_color(if selected { p::blue() } else { p::muted() })
                .document_child(number.map(|n| n.to_string()).unwrap_or_default())
                .when(commented, |gutter| {
                    gutter.child(
                        div()
                            .absolute()
                            .right(px(2.0))
                            .top(px(8.0))
                            .size(px(4.0))
                            .rounded_full()
                            .bg(p::blue()),
                    )
                });
            let row = div()
                .group("diff-line")
                .relative()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .h(px(20.0))
                .flex()
                .bg(background)
                .when(selected, |row| {
                    row.bg(p::primary_alpha(0.14)).child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(2.0))
                            .bg(p::blue()),
                    )
                });
            let row = row
                .document_child(gutter)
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
                );
            match (index.filter(|_| commentable && line.is_some()), line) {
                (Some(index), Some(_)) => {
                    let begin_path = path.to_string();
                    let move_path = path.to_string();
                    // The press target is laid over the number and marker
                    // columns, above the text they hold, so a press anywhere
                    // in the gutter starts a selection.
                    row.on_mouse_move(cx.listener(
                        move |shell, event: &MouseMoveEvent, _window, cx| {
                            if event.pressed_button == Some(MouseButton::Left) {
                                shell.extend_review_selection(scope, &move_path, side, index, cx);
                            }
                        },
                    ))
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .w(px(60.0))
                            .h(px(20.0))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |shell, event: &MouseDownEvent, _window, cx| {
                                    cx.stop_propagation();
                                    shell.begin_review_selection(
                                        scope,
                                        &begin_path,
                                        side,
                                        index,
                                        event.modifiers.shift,
                                        cx,
                                    );
                                }),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(px(43.0))
                                    .top(px(2.0))
                                    .size(px(16.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .bg(p::blue())
                                    .invisible()
                                    .group_hover("diff-line", |style| style.visible())
                                    .child(icon("plus", 11.0, p::primary_foreground())),
                            ),
                    )
                }
                _ => row,
            }
        };
        if split {
            let left = cell(old, DiffSide::Old);
            let right = cell(new, DiffSide::New);
            // A list item is laid out as a root, which shrinks to its
            // content unless it asks for the list's width: without it each
            // side was only as wide as its text and the columns drifted.
            div()
                .w_full()
                .h(px(20.0))
                .flex()
                .document_child(left)
                .document_child(div().w(px(1.0)).flex_none().bg(p::card_border()))
                .document_child(right)
                .into_any_element()
        } else {
            cell(old.or(new), DiffSide::Both)
                .w_full()
                .into_any_element()
        }
    }
}

/// A comment card or box in its row: indented past the gutter in the
/// unified view, in its side's column in split view.
fn review_row_slot(side: DiffSide, split: bool, element: AnyElement) -> AnyElement {
    if !split {
        // The unified body is as wide as its longest line and scrolls
        // sideways; the card stays narrow enough to sit in the visible part.
        return div()
            .w_full()
            .pl(px(60.0))
            .pr(px(12.0))
            .child(div().max_w(px(UNIFIED_CARD_MAX_WIDTH)).child(element))
            .into_any_element();
    }
    let column = |shown: bool, element: Option<AnyElement>| {
        div()
            .flex_1()
            .min_w_0()
            .px(px(12.0))
            .when(!shown, |column| column.bg(p::hover()))
            .children(element)
    };
    let new_side = side != DiffSide::Old;
    let (left, right) = if new_side {
        (None, Some(element))
    } else {
        (Some(element), None)
    };
    div()
        .w_full()
        .flex()
        .child(column(!new_side, left))
        .child(div().w(px(1.0)).flex_none().bg(p::card_border()))
        .child(column(new_side, right))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::review_comments::ReviewDrafts;

    fn line(kind: DiffLineKind, old: Option<usize>, new: Option<usize>) -> DiffLine {
        DiffLine {
            kind,
            old_line: old,
            new_line: new,
            text: format!("{kind:?}"),
        }
    }

    /// Context 1, old 2 replaced by new 2-3, context 3/4.
    fn lines() -> Vec<DiffLine> {
        use DiffLineKind::*;
        vec![
            line(Context, Some(1), Some(1)),
            line(Deletion, Some(2), None),
            line(Addition, None, Some(2)),
            line(Addition, None, Some(3)),
            line(Context, Some(3), Some(4)),
        ]
    }

    fn scope() -> backend_protocol::GitScope {
        backend_protocol::GitScope::Run(backend_protocol::RunId::from_uuid(Uuid::from_u128(7)))
    }

    #[test]
    fn split_rows_keep_each_sides_line_index() {
        let rows = line_rows(&lines(), &HashSet::new(), true);
        assert_eq!(
            rows,
            [
                VisibleDiffRow::Split(Some(0), Some(0)),
                VisibleDiffRow::Split(Some(1), Some(2)),
                VisibleDiffRow::Split(None, Some(3)),
                VisibleDiffRow::Split(Some(4), Some(4)),
            ]
        );
        let unified = line_rows(&lines(), &HashSet::new(), false);
        assert_eq!(unified.len(), 5);
        assert_eq!(unified[2], VisibleDiffRow::Unified(2));
    }

    #[test]
    fn a_card_follows_the_last_line_of_its_comment_in_both_views() {
        let lines = lines();
        let mut drafts = ReviewDrafts::default();
        let id = drafts
            .add(
                scope(),
                "a.rs",
                CommentAnchor::from_rows(&lines, DiffSide::New, 2, 3).unwrap(),
                "why?",
            )
            .unwrap();
        let comments = drafts.comments(scope());
        let revision = stable_text_hash("why?");
        let split = with_review_rows(
            line_rows(&lines, &HashSet::new(), true),
            &lines,
            comments,
            None,
            true,
        );
        assert_eq!(
            split[3],
            VisibleDiffRow::Comment {
                index: 0,
                id,
                side: DiffSide::New,
                revision
            }
        );
        let unified = with_review_rows(
            line_rows(&lines, &HashSet::new(), false),
            &lines,
            comments,
            None,
            false,
        );
        assert_eq!(
            unified[4],
            VisibleDiffRow::Comment {
                index: 0,
                id,
                side: DiffSide::Both,
                revision
            }
        );
        // Editing swaps the card for the comment box in place.
        let anchor = comments[0].anchor.clone();
        let editing = with_review_rows(
            line_rows(&lines, &HashSet::new(), false),
            &lines,
            comments,
            Some((&anchor, Some(id))),
            false,
        );
        assert_eq!(
            editing[4],
            VisibleDiffRow::Composer {
                side: DiffSide::Both,
                editing: Some(id)
            }
        );
        assert_eq!(editing.len(), 6);
    }

    #[test]
    fn a_new_comment_box_opens_under_a_removed_line_in_the_old_column() {
        let lines = lines();
        let anchor = CommentAnchor::from_rows(&lines, DiffSide::Old, 1, 1).unwrap();
        let rows = with_review_rows(
            line_rows(&lines, &HashSet::new(), true),
            &lines,
            &[],
            Some((&anchor, None)),
            true,
        );
        assert_eq!(
            rows[2],
            VisibleDiffRow::Composer {
                side: DiffSide::Old,
                editing: None
            }
        );
    }

    #[test]
    fn wide_characters_wrap_at_half_the_columns() {
        assert_eq!(wrapped_lines("", 10), 1);
        assert_eq!(wrapped_lines("abcdefghij", 20), 1);
        assert_eq!(wrapped_lines("満室時に返す", 6), 2);
        assert_eq!(wrapped_lines("満室時に返すよ", 6), 3);
        assert_eq!(wrapped_lines("one\ntwo", 20), 2);
    }

    #[test]
    fn only_the_rows_that_changed_are_spliced() {
        let before = vec![
            VisibleDiffRow::Unified(0),
            VisibleDiffRow::Unified(1),
            VisibleDiffRow::Unified(2),
        ];
        let mut after = before.clone();
        after.insert(
            2,
            VisibleDiffRow::Composer {
                side: DiffSide::Both,
                editing: None,
            },
        );
        assert_eq!(changed_rows(&before, &after), (2..2, 1));
        assert_eq!(changed_rows(&after, &before), (2..3, 0));
        assert_eq!(changed_rows(&before, &before), (3..3, 0));
    }
}
