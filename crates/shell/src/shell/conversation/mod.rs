//! Conversation projection, virtualized rows, and message rendering.

mod approvals;
mod captures;
pub(super) use captures::CapturePrivacy;

use super::*;
use crate::motion::{
    framer_ease_out, framer_spring_no_bounce_progress, tailwind_ease_out, ui_standard_ease,
    TweenExt as _,
};
use gpui::{point, uniform_list, FontWeight, ListSizingBehavior, ScrollStrategy};

mod annotations;
mod attachments;
mod conflicts;
mod find;
mod gfm;
mod image_source;
mod markdown;
mod model;
mod plan;
mod presentation;
mod request_fold;
mod scrolling;
mod selection;
mod session_mention;
mod sticky;
mod svg_preview;
mod tool_cards;
use tool_cards::{edit_count_labels, file_edit_card_segments};
mod types;
mod view_state;
use request_fold::RequestSurface;
use svg_preview::DiagramKind;
use view_state::{save_session_scroll, saved_session_scroll, SavedSessionScroll};

pub(in crate::shell) use attachments::annotation_number;
use attachments::{
    image_pill_slot, image_reference_pill, missing_image_pill, page_annotations_card,
};
pub(super) use image_source::{
    absolute_image_target, attached_image_path, local_image_source, remote_image_source,
};
pub(super) use markdown::*;
pub(super) use model::{local_image_paths, ConversationModel};
pub(super) use presentation::*;
pub(super) use selection::*;
pub(super) use session_mention::*;
pub(super) use types::*;
pub(super) use view_state::{ConversationViewState, IMAGE_PREVIEW_DELAY};

pub(in crate::shell) struct MessageSelectionScope<'a> {
    cell: &'a Cell<bool>,
    previous: bool,
}
impl Drop for MessageSelectionScope<'_> {
    fn drop(&mut self) {
        self.cell.set(self.previous);
    }
}

/// A session mention in a painted inline text.
struct ConversationSessionMention {
    range: Range<usize>,
    task_id: TaskId,
    agent: Option<String>,
    focus: FocusHandle,
}

/// The session a hovered link range opens, when that link is a mention.
fn mentioned_session_at(
    links: &[ConversationLink],
    range: Option<&Range<usize>>,
) -> Option<TaskId> {
    let range = range?;
    links
        .iter()
        .find(|link| link.hit_range == *range)
        .and_then(|link| match link.action {
            ConversationLinkAction::Session { task_id, .. } => Some(task_id),
            _ => None,
        })
}

/// Where a run of painted text sits. A run that wraps spans the whole text
/// width, the way an inline element's box does.
fn text_range_anchor(
    layout: &gpui::TextLayout,
    range: &Range<usize>,
) -> Option<SessionPreviewAnchor> {
    let start = layout.position_for_index(range.start)?;
    let end = layout.position_for_index(range.end)?;
    let left = if start.y == end.y {
        start.x
    } else {
        layout.bounds().left()
    };
    Some(SessionPreviewAnchor::Text {
        left: f32::from(left),
        top: f32::from(start.y),
        bottom: f32::from(end.y + layout.line_height()),
    })
}

/// Tight rectangles for the glyphs of a link, grouped by painted line.
fn link_outline_runs(glyphs: impl IntoIterator<Item = Bounds<Pixels>>) -> Vec<Bounds<Pixels>> {
    let mut runs: Vec<Bounds<Pixels>> = Vec::new();
    for glyph in glyphs {
        if glyph.size.width <= px(0.0) {
            continue;
        }
        if let Some(last) = runs.last_mut().filter(|last| last.top() == glyph.top()) {
            *last = Bounds::from_corners(
                point(last.left().min(glyph.left()), last.top()),
                point(last.right().max(glyph.right()), last.bottom()),
            );
        } else {
            runs.push(glyph);
        }
    }
    runs
}

/// Bounds of each painted glyph of `range`, a full line tall. A glyph's width
/// runs to where the next one starts, so the last glyph of an inline box
/// reaches over the box's right padding.
fn range_glyph_bounds<'a>(
    layout: &'a gpui::TextLayout,
    text: &'a str,
    range: Range<usize>,
) -> impl Iterator<Item = Bounds<Pixels>> + 'a {
    let start = range.start;
    text[range].char_indices().filter_map(move |(offset, ch)| {
        let index = start + offset;
        if ch == '\n' {
            return None;
        }
        let glyph_start = layout.position_for_index(index)?;
        let glyph_end = layout.position_for_index(index + ch.len_utf8())?;
        let advance = if glyph_start.y == glyph_end.y {
            glyph_end.x - glyph_start.x
        } else {
            let line_start = text[..index].rfind('\n').map_or(0, |at| at + 1);
            let shaped = layout.line_layout_for_index(index)?;
            shaped
                .unwrapped_layout
                .x_for_index(index + ch.len_utf8() - line_start)
                - shaped.unwrapped_layout.x_for_index(index - line_start)
        };
        Some(glyph_bounds(
            glyph_start,
            glyph_end,
            advance,
            layout.line_height(),
        ))
    })
}

/// Where a glyph is painted, from the positions of its start and end index.
/// The position of a wrap-boundary index is the end of the line before it, so
/// a glyph whose start and end fall on different lines is the first glyph of
/// the later line and ends where its end position is.
fn glyph_bounds(
    start: Point<Pixels>,
    end: Point<Pixels>,
    advance: Pixels,
    line_height: Pixels,
) -> Bounds<Pixels> {
    let origin = if start.y == end.y {
        start
    } else {
        point(end.x - advance, end.y)
    };
    Bounds::new(origin, size(advance, line_height))
}

/// The monospace face, size and side padding of each code span, laid out by
/// the text itself so the surrounding prose makes room for the pill.
fn inline_code_metrics(
    code_ranges: &[Range<usize>],
    text_size: f32,
) -> Vec<gpui::InlineTextMetrics> {
    code_ranges
        .iter()
        .filter(|range| !range.is_empty())
        .map(|range| gpui::InlineTextMetrics {
            range: range.clone(),
            font_size: Some(px(text_size * INLINE_CODE_SCALE)),
            padding_left: px(INLINE_CODE_PADDING_X),
            padding_right: px(INLINE_CODE_PADDING_X),
        })
        .collect()
}

/// Rounded fills behind code spans. Painted before the text, so selection and
/// find highlights stay on top; a span that wraps gets one pill per line.
fn inline_code_pills(
    layout: gpui::TextLayout,
    text: String,
    code_ranges: Vec<Range<usize>>,
    text_size: f32,
) -> Option<impl IntoElement> {
    if code_ranges.is_empty() {
        return None;
    }
    Some(
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let line_height = layout.line_height();
                let height =
                    px(text_size * INLINE_CODE_SCALE * INLINE_CODE_HEIGHT_EM).min(line_height);
                let inset = (line_height - height) / 2.0;
                // A span that opens a wrapped line loses its left padding to
                // the wrap, so its pill starts at the text edge.
                let text_left = layout.bounds().left();
                for range in &code_ranges {
                    let lines =
                        link_outline_runs(range_glyph_bounds(&layout, &text, range.clone()));
                    for (index, line) in lines.iter().enumerate() {
                        let left = if index == 0 {
                            (line.left() - px(INLINE_CODE_PADDING_X)).max(text_left)
                        } else {
                            line.left()
                        };
                        window.paint_quad(
                            gpui::fill(
                                Bounds::from_corners(
                                    point(left, line.top() + inset),
                                    point(line.right(), line.top() + inset + height),
                                ),
                                p::bubble_bg(),
                            )
                            .corner_radii(px(INLINE_CODE_RADIUS)),
                        );
                    }
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

/// Paints what text layout cannot: each mention's agent logo on the room held
/// for it, and the outline of a mention that has keyboard focus. Lays out after
/// the text, so the text's positions are known.
fn session_mention_overlay(
    mentions: &Rc<Vec<ConversationSessionMention>>,
    layout: gpui::TextLayout,
) -> Option<impl IntoElement> {
    if mentions.is_empty() {
        return None;
    }
    const LOGO_SIZE: f32 = 12.0;
    let logo_mentions = mentions.clone();
    let logo_layout = layout.clone();
    let mentions = mentions.clone();
    Some(
        canvas(
            move |_bounds, window, cx| {
                let line_height = logo_layout.line_height();
                let mut logos = Vec::<AnyElement>::new();
                for mention in logo_mentions.iter() {
                    let (Some(start), Some(mut logo)) = (
                        logo_layout.position_for_index(mention.range.start),
                        agent_logo(mention.agent.as_deref(), LOGO_SIZE, p::icon_fg()),
                    ) else {
                        continue;
                    };
                    let origin =
                        gpui::point(start.x, start.y + (line_height - px(LOGO_SIZE)) / 2.0);
                    logo.prepaint_as_root(
                        origin,
                        size(px(LOGO_SIZE), px(LOGO_SIZE)).into(),
                        window,
                        cx,
                    );
                    logos.push(logo);
                }
                logos
            },
            move |_bounds, mut logos: Vec<AnyElement>, window, cx| {
                for logo in &mut logos {
                    logo.paint(window, cx);
                }
                let line_height = layout.line_height();
                for mention in mentions.iter() {
                    if !mention.focus.is_focused(window) {
                        continue;
                    }
                    let Some(SessionPreviewAnchor::Text { left, top, bottom }) =
                        text_range_anchor(&layout, &mention.range)
                    else {
                        continue;
                    };
                    let right = layout
                        .position_for_index(mention.range.end)
                        .map_or(left, |end| f32::from(end.x))
                        .max(left + f32::from(line_height));
                    gpui::Refineable::refined(
                        gpui::Style::default(),
                        p::focus_ring_style(gpui::StyleRefinement::default()),
                    )
                    .paint(
                        Bounds::from_corners(
                            gpui::point(px(left), px(top)),
                            gpui::point(px(right), px(bottom)),
                        ),
                        window,
                        cx,
                        |_, _| {},
                    );
                }
            },
        )
        .absolute()
        .inset_0(),
    )
}

impl ConversationListView {
    fn new(
        tab_id: TabId,
        shell: WeakEntity<ChroShell>,
        state: ListState,
        content: ConversationListContent,
        registry: SharedSelectionRegistry,
        presentation: ConversationListPresentation,
        clock: Rc<dyn ui_core::host::Clock>,
    ) -> Self {
        let ConversationListPresentation {
            active_find_row,
            selection,
            can_load_earlier,
            anchored,
            anchor_row,
        } = presentation;
        let scroll_is_scrolled = Rc::new(Cell::new(false));
        let anchor_following = Rc::new(Cell::new(anchored));
        if anchored {
            if let Some(anchor_row) = anchor_row {
                state.scroll_to(ListOffset {
                    item_ix: anchor_row,
                    offset_in_item: Pixels::ZERO,
                });
            }
        }
        Self {
            last_rendered_content: None,
            renders: 0,
            subscriptions: Vec::new(),
            tab_id,
            shell,
            state,
            content,
            registry,
            active_find_row,
            selection,
            can_load_earlier,
            anchored,
            anchor_row,
            anchor_end_space: Pixels::ZERO,
            anchor_following,
            scroll_is_scrolled,
            previous_top: Rc::new(Cell::new(0.0)),
            reset_scroll_baseline: Rc::new(Cell::new(true)),
            keyboard_motion: None,
            center_row: Rc::new(Cell::new(None)),
            pending_keyboard: Rc::new(Cell::new(None)),
            pending_navigation: Rc::new(Cell::new(None)),
            header_frame: Rc::default(),
            bottom_presence: SurfaceStore::new(clock),
        }
    }

    fn sync(
        &mut self,
        state: ListState,
        content: ConversationListContent,
        presentation: ConversationListPresentation,
        cx: &mut Context<Self>,
    ) {
        let ConversationListPresentation {
            active_find_row,
            selection,
            can_load_earlier,
            anchored,
            anchor_row,
        } = presentation;
        if self.content.promote_if_equal(&content)
            && self.active_find_row == active_find_row
            && self.selection == selection
            && self.can_load_earlier == can_load_earlier
            && self.anchored == anchored
            && self.anchor_row == anchor_row
        {
            return;
        }
        let mode_changed = self.anchored != anchored;
        let previous_scroll_top = self.state.logical_scroll_top();

        if mode_changed {
            if self.content == content {
                // Anchored and ordinary transcript layouts use independent
                // ListStates. Seed the newly selected layout once per switch;
                // only actual measurements from unchanged rows become hints.
                state.set_size_hints(
                    0..state.item_count(),
                    self.state.measured_heights(0..self.state.item_count()),
                );
            }
            self.reset_scroll_baseline.set(true);
            if anchored {
                self.anchor_following.set(true);
                self.scroll_is_scrolled.set(false);
                // The reserve is measured, never guessed: the anchored turn
                // has not been laid out yet, so there is nothing to reserve
                // until the next frame measures it.
                self.anchor_end_space = Pixels::ZERO;
            } else if self.anchor_following.get() {
                pin_conversation_list_to_bottom(&state);
                self.scroll_is_scrolled.set(false);
            } else {
                state.scroll_to(previous_scroll_top);
            }
        }

        self.state = state;
        self.content = content;
        self.active_find_row = active_find_row;
        self.selection = selection;
        self.can_load_earlier = can_load_earlier;
        self.anchored = anchored;
        let anchor_changed = self.anchor_row != anchor_row;
        self.anchor_row = anchor_row;
        // Both list modes and selection geometry were reconciled together
        // against the exact row projection before this cached view is synced.
        if anchored && self.anchor_following.get() && (mode_changed || anchor_changed) {
            if let Some(anchor_row) = anchor_row {
                self.state.scroll_to(ListOffset {
                    item_ix: anchor_row,
                    offset_in_item: Pixels::ZERO,
                });
            }
        }
        cx.notify();
    }

    /// Height of the anchored turn: from the top of its first row down to the
    /// bottom of the lowest row the list has laid out. Rows below the viewport
    /// are never measured, so the walk stops once the turn already fills the
    /// viewport. `None` means the anchor row itself has no measured bounds —
    /// the list has either scrolled past it or has not laid it out yet.
    fn anchored_tail_height(&self, anchor_row: usize, viewport_height: Pixels) -> Option<Pixels> {
        let anchor_top = self.state.bounds_for_item(anchor_row)?.top();
        let mut tail = Pixels::ZERO;
        for row in anchor_row..self.state.item_count() {
            let Some(bounds) = self.state.bounds_for_item(row) else {
                continue;
            };
            tail = tail.max(bounds.bottom() - anchor_top);
            if tail >= viewport_height {
                break;
            }
        }
        Some(tail)
    }

    fn update_anchor_end_space(&mut self, window: &Window) -> Pixels {
        let Some(anchor_row) = self.anchor_row.filter(|_| self.anchored) else {
            self.anchor_end_space = Pixels::ZERO;
            self.anchor_following.set(false);
            return Pixels::ZERO;
        };
        let viewport_height = self.state.viewport_bounds().size.height;
        // The reserve is always the viewport minus the measured turn, and so
        // always smaller than the viewport. A list whose own padding fills its
        // bounds paints no rows at all, which reads as an empty transcript, so
        // an unmeasurable turn reserves nothing: it is either already taller
        // than the viewport, or the next frame measures it.
        let tail_height = self.anchored_tail_height(anchor_row, viewport_height);
        self.anchor_end_space = conversation_anchor_end_space(viewport_height, tail_height);

        if self.anchor_following.get() {
            // A turn spliced in this frame is measured by the layout that
            // follows this render, so ask for the frame that can reserve for
            // it. Once it is measured, or once following has scrolled past it,
            // no further frame is requested.
            let awaiting_measurement = tail_height.is_none()
                && viewport_height > Pixels::ZERO
                && self.state.logical_scroll_top().item_ix <= anchor_row;
            if self.anchor_end_space > Pixels::ZERO {
                self.state.scroll_to(ListOffset {
                    item_ix: anchor_row,
                    offset_in_item: Pixels::ZERO,
                });
            } else if anchor_row + 1 < self.state.item_count() {
                self.state.scroll_to(ListOffset {
                    item_ix: self.state.item_count(),
                    offset_in_item: Pixels::ZERO,
                });
            }
            if awaiting_measurement {
                window.request_animation_frame();
            }
        }
        self.anchor_end_space
    }
}

impl Render for ConversationListView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.last_rendered_content = Some(self.content.clone());
        self.renders += 1;
        // The view holds its shell weakly; a frame borrows it while it builds.
        let Some(shell) = self.shell.upgrade() else {
            return gpui::Empty.into_any_element();
        };
        let compact = shell.read(cx).is_edge();
        self.advance_keyboard_scroll(ShellHost::now(cx), window);
        self.follow_selection_drag(window, cx);
        self.registry.borrow_mut().begin_frame();
        let anchor_end_space = self.update_anchor_end_space(window);
        if self.anchored && !self.anchor_following.get() && self.scroll_is_scrolled.get() {
            let viewport_bottom = self.state.viewport_bounds().bottom();
            let tail_bottom = self
                .state
                .item_count()
                .checked_sub(1)
                .and_then(|last_row| self.state.bounds_for_item(last_row))
                .map(|bounds| bounds.bottom());
            if tail_bottom.is_some_and(|tail| tail + anchor_end_space <= viewport_bottom + px(0.5))
            {
                self.anchor_following.set(true);
                self.scroll_is_scrolled.set(false);
                if anchor_end_space > Pixels::ZERO {
                    if let Some(anchor_row) = self.anchor_row {
                        self.state.scroll_to(ListOffset {
                            item_ix: anchor_row,
                            offset_in_item: Pixels::ZERO,
                        });
                    }
                } else {
                    pin_conversation_list_to_bottom(&self.state);
                }
                let shell = self.shell.clone();
                let tab_id = self.tab_id;
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, _cx| {
                        shell.conversation_views.follow_bottom.insert(tab_id, true);
                    });
                });
            }
        }
        let state = self.state.clone();
        let tab_id = self.tab_id;
        let active_find_row = self.active_find_row;
        let can_load_earlier = self.can_load_earlier;
        let list_shell = shell.clone();
        let ConversationListContent(groups) = self.content.clone();
        let list_top_padding = if self.anchored || compact {
            Pixels::ZERO
        } else {
            px(20.0)
        };
        let list_bottom_padding = if self.anchored {
            anchor_end_space
        } else {
            px(20.0)
        };
        // A message's pixel-sized Markdown (table columns) is built before GPUI
        // lays the row out, so it is fitted to the column width the list
        // measured on its last layout.
        let list_width = f32::from(self.state.viewport_bounds().size.width);
        let markdown_width = if compact && list_width > 0.0 {
            list_width
        } else {
            conversation_markdown_width(list_width)
        };
        let header_frame = self.header_frame.clone();
        let row_frame = header_frame.clone();
        let rows = list(state, move |row_index, _window, cx| {
            list_shell.update(cx, |shell, cx| {
                shell
                    .conversation_views
                    .set_markdown_width(tab_id, markdown_width);
                let row = &groups[row_index];
                let element = shell.rich_conversation_row(
                    tab_id,
                    row_index,
                    row,
                    ConversationRowPresentation {
                        latest_plan: plan::latest_in_row(&groups, row_index),
                        settled_work: settled_work_section(&groups, row_index),
                        active_find: active_find_row == Some(row_index),
                        can_load_earlier,
                        header_frame: row_frame.clone(),
                    },
                    cx,
                );
                shell.accessible(
                    format!("transcript-row-{tab_id}-{row_index}-{}", row.group_key),
                    transcript_row_node(row, shell.locale()),
                    element,
                )
            })
        })
        .with_cached_layout()
        .size_full()
        .pt(list_top_padding)
        .pb(list_bottom_padding)
        .into_any_element();
        let rows = shell.update(cx, |shell, cx| {
            shell.accessible_scope(transcript_accessibility_scope(tab_id), rows, cx)
        });
        let rows = sticky::Transcript {
            element: rows,
            frame: header_frame,
            state: self.state.clone(),
            shell: shell.clone(),
            tab_id,
            content: self.content.clone(),
            scroll_is_scrolled: self.scroll_is_scrolled.clone(),
            anchor_following: self.anchor_following.clone(),
            previous_top: self.previous_top.clone(),
            reset_scroll_baseline: self.reset_scroll_baseline.clone(),
            padding: list_top_padding + list_bottom_padding,
            top_padding: list_top_padding,
            anchored: self.anchored,
            center_row: self.center_row.clone(),
            pending_keyboard: self.pending_keyboard.clone(),
            pending_navigation: self.pending_navigation.clone(),
        };
        let scroll_to_bottom = self.bottom_presence.render(
            format!("conversation-bottom-presence-{tab_id}"),
            self.scroll_is_scrolled.get().then_some(()),
            POPUP_DURATION,
            |_| {
                let state = self.state.clone();
                let shell = self.shell.clone();
                let tab_id = self.tab_id;
                let anchor_row = self.anchor_row;
                let anchored = self.anchored;
                let anchor_following = self.anchor_following.clone();
                let scroll_is_scrolled = self.scroll_is_scrolled.clone();
                div()
                    .id(SharedString::from(format!(
                        "conversation-scroll-to-bottom-{tab_id}"
                    )))
                    .absolute()
                    .bottom(px(10.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "conversation-scroll-to-bottom-button-{tab_id}"
                            )))
                            .size(px(32.0))
                            .rounded_full()
                            .border_1()
                            .border_color(p::card_border())
                            .bg(p::canvas())
                            .shadow_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()))
                            .on_click(move |event: &ClickEvent, _window, cx| {
                                if !event.standard_click() {
                                    return;
                                }
                                cx.stop_propagation();
                                anchor_following.set(anchored);
                                scroll_is_scrolled.set(false);
                                if anchored && anchor_end_space > Pixels::ZERO {
                                    if let Some(anchor_row) = anchor_row {
                                        state.scroll_to(ListOffset {
                                            item_ix: anchor_row,
                                            offset_in_item: Pixels::ZERO,
                                        });
                                    }
                                } else {
                                    pin_conversation_list_to_bottom(&state);
                                }
                                let _ = shell.update(cx, |shell, cx| {
                                    if let Some(view) = shell
                                        .conversation_views
                                        .list_views
                                        .borrow()
                                        .get(&tab_id)
                                        .cloned()
                                    {
                                        view.update(cx, |view, _cx| {
                                            view.keyboard_motion = None;
                                            view.pending_keyboard.set(None);
                                            view.pending_navigation.set(None);
                                            view.center_row.set(None);
                                        });
                                    }
                                    shell.end_latest_prompt_landing(tab_id);
                                    shell.conversation_views.follow_bottom.insert(tab_id, true);
                                    cx.notify();
                                });
                            })
                            .child(icon("arrow-down", 14.0, p::muted())),
                    )
                    .surface_motion(POPUP_DURATION, Point::default())
            },
        );
        let pointer_shell = self.shell.clone();
        let menu_shell = self.shell.clone();
        let dismiss_shell = self.shell.clone();
        div()
            .id(SharedString::from(format!("conversation-scroll-{tab_id}")))
            .size_full()
            .relative()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, move |event, _window, cx| {
                let _ = pointer_shell.update(cx, |shell, cx| {
                    shell.begin_text_selection(tab_id, event, cx);
                });
            })
            .on_mouse_down(MouseButton::Right, move |event, _window, cx| {
                let _ = menu_shell.update(cx, |shell, cx| {
                    shell.open_conversation_context_menu(tab_id, event.position, cx);
                });
            })
            // Pressing anywhere else — the composer above all — collapses the
            // selection, so the transcript and the focused field never both
            // hold one and Copy always has a single candidate.
            .on_mouse_down_out(move |event, _window, cx| {
                if event.button != MouseButton::Left {
                    return;
                }
                let _ = dismiss_shell.update(cx, |shell, cx| {
                    shell.clear_text_selection(tab_id, cx);
                });
            })
            .child(
                div()
                    .size_full()
                    .when(compact, |column| {
                        column
                            .pl(px(14.0))
                            .pr(px(12.0))
                            .text_color(crate::edge::style::ink())
                    })
                    .child(rows),
            )
            .child(list_scrollbar(
                SharedString::from(format!("conversation-scrollbar-{tab_id}")),
                self.state.clone(),
            ))
            .children(scroll_to_bottom)
            .into_any_element()
    }
}

impl ConversationListView {
    /// Scrolls for a navigation key and reports whether the key applied. Moving
    /// up releases the tail like a wheel would; reaching the end re-follows it.
    pub(in crate::shell) fn scroll_for_key(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) -> bool {
        let viewport = self.state.viewport_bounds().size.height;
        let Some(scroll) = keyboard_scroll(key, modifiers, viewport) else {
            return false;
        };
        if matches!(scroll, KeyboardScroll::Start)
            || matches!(scroll, KeyboardScroll::By(distance) if distance < Pixels::ZERO)
        {
            self.scroll_is_scrolled.set(true);
            self.anchor_following.set(false);
            let shell = self.shell.clone();
            let tab_id = self.tab_id;
            cx.defer(move |cx| {
                let _ = shell.update(cx, |shell, _cx| {
                    shell.conversation_views.follow_bottom.insert(tab_id, false);
                });
            });
        }
        self.state.clone().measure_all();
        self.pending_keyboard.set(Some(scroll));
        cx.notify();
        true
    }

    fn start_keyboard_scroll(&mut self, scroll: KeyboardScroll, cx: &mut Context<Self>) {
        let now = ShellHost::now(cx);
        self.advance_keyboard_scroll_position(now);
        let current = f32::from(-self.state.scroll_px_offset_for_scrollbar().y);
        let maximum = f32::from(conversation_scroll_max(
            &self.state,
            if self.anchored {
                self.anchor_end_space
            } else {
                px(40.0)
            },
        ));
        let target = match scroll {
            KeyboardScroll::By(distance) => {
                scrolling::keyboard_target(current, f32::from(distance), maximum)
            }
            KeyboardScroll::Start => 0.0,
            KeyboardScroll::End => maximum,
        };
        self.keyboard_motion = Some(KeyboardMotion {
            from: current,
            to: target,
            started_at: now,
            last_position: current,
        });
        let following = !self.scroll_is_scrolled.get() && target >= current;
        if !following {
            self.anchor_following.set(false);
        }
        let tab_id = self.tab_id;
        let shell = self.shell.clone();
        cx.defer(move |cx| {
            let _ = shell.update(cx, |shell, _cx| {
                shell
                    .conversation_views
                    .follow_bottom
                    .insert(tab_id, following);
            });
        });
        cx.notify();
    }

    fn advance_keyboard_scroll_position(&mut self, now: Tick) {
        let Some(motion) = &mut self.keyboard_motion else {
            return;
        };
        let current = f32::from(-self.state.scroll_px_offset_for_scrollbar().y);
        if (current - motion.last_position).abs() > 0.5 {
            self.keyboard_motion = None;
            return;
        }
        let progress = now
            .saturating_duration_since(motion.started_at)
            .as_secs_f32()
            / 0.125;
        let position = scrolling::keyboard_position(motion.from, motion.to, progress);
        self.state.scroll_to(self.state.logical_scroll_top());
        self.state.scroll_by(px(position - current));
        motion.last_position = position;
        if progress >= 1.0 {
            self.keyboard_motion = None;
        }
    }

    fn advance_keyboard_scroll(&mut self, now: Tick, window: &mut Window) {
        self.advance_keyboard_scroll_position(now);
        if self.keyboard_motion.is_some() {
            window.request_animation_frame();
        }
    }

    /// Keep a drag selection alive past the viewport: scroll toward the
    /// pointer and move the head to the nearest painted text. The resolve runs
    /// against the last painted frame, so it must precede `begin_frame`.
    fn follow_selection_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dragging = self.shell.upgrade().is_some_and(|shell| {
            shell.read(cx).conversation_views.selection_drag == Some(self.tab_id)
        });
        if !dragging {
            return;
        }
        let pointer = window.mouse_position();
        let viewport = self.state.viewport_bounds();
        if viewport.size.height <= Pixels::ZERO {
            return;
        }
        let overshoot = if pointer.y < viewport.top() {
            pointer.y - viewport.top()
        } else if pointer.y > viewport.bottom() {
            pointer.y - viewport.bottom()
        } else {
            return;
        };
        const MAX_OVERSHOOT: f32 = 48.0;
        const SPEED: f32 = 0.35;
        let step = overshoot.max(px(-MAX_OVERSHOOT)).min(px(MAX_OVERSHOOT)) * SPEED;
        self.state.scroll_by(step);
        self.scroll_is_scrolled.set(true);
        if let Some(head) = self.registry.borrow().resolve(pointer) {
            let shell = self.shell.clone();
            cx.defer(move |cx| {
                let _ = shell.update(cx, |shell, cx| shell.extend_text_selection_to(head, cx));
            });
        }
        window.request_animation_frame();
    }
}

/// Whether a tab presents its conversation rather than the launcher. Home and
/// new-chat tabs switch to the conversation the moment their prompt is
/// submitted, before the backend has created the task.
/// How a project appears in a project choice: the chat project reads as the
/// chats section, every other project by its name.
pub(super) fn project_choice_label(
    project: &backend_protocol::Project,
    locale: Locale,
) -> (&'static str, String) {
    if project.is_general {
        (
            "messages-square",
            locale.original_text(T::ChatsSection).to_owned(),
        )
    } else {
        ("folder", project.name.clone())
    }
}

pub(super) fn shows_conversation(kind: &TabKind, prompt_submitted: bool) -> bool {
    match kind {
        TabKind::Session {
            task_id: Some(_), ..
        } => true,
        TabKind::Overview | TabKind::Session { task_id: None, .. } => prompt_submitted,
        _ => false,
    }
}

fn conversation_scroll_max(state: &ListState, padding: Pixels) -> Pixels {
    let viewport = state.viewport_bounds();
    let current = -state.scroll_px_offset_for_scrollbar().y;
    state
        .item_count()
        .checked_sub(1)
        .and_then(|row| state.bounds_for_item(row))
        .map_or(state.max_offset_for_scrollbar().y + padding, |last| {
            px(scrolling::scroll_max(
                f32::from(last.bottom() - viewport.top() + current),
                f32::from(viewport.size.height),
                f32::from(padding),
            ))
        })
}

fn pin_conversation_list_to_bottom(state: &ListState) {
    state.scroll_to(ListOffset {
        item_ix: state.item_count(),
        offset_in_item: Pixels::ZERO,
    });
}

/// The space reserved below an anchored turn so its first row can sit at the
/// top of the viewport. `anchored_tail_height` is `None` while the turn has no
/// measured bounds, and then nothing is reserved: a guessed reserve is worse
/// than none, because a list whose own padding fills its bounds paints no rows
/// at all and the transcript reads as empty.
pub(in crate::shell) fn conversation_anchor_end_space(
    viewport_height: Pixels,
    anchored_tail_height: Option<Pixels>,
) -> Pixels {
    let Some(anchored_tail_height) = anchored_tail_height else {
        return Pixels::ZERO;
    };
    (viewport_height - anchored_tail_height).max(Pixels::ZERO)
}

/// The marker a `- [ ]` / `- [x]` item shows in place of its bullet. The
/// transcript never authors task state, so the box is a read-only mark.
/// One segment that opens its own line, dropped when the text is empty.
fn new_line(text: &str) -> Vec<(String, SegmentJoin)> {
    if text.is_empty() {
        return Vec::new();
    }
    vec![(text.to_string(), SegmentJoin::NewLine)]
}

/// Only an annotation containing a line break folds to its opening.
fn annotation_is_multiline(content: &str) -> bool {
    content.contains('\n')
}

fn collapsed_annotation_text(content: &str) -> String {
    let first = content.lines().next().unwrap_or(content);
    let shortened = first.chars().take(180).collect::<String>();
    if first.chars().count() > 180 {
        format!("{shortened}…")
    } else {
        shortened
    }
}

/// The text a tool step's detail card claims, mirroring
/// [`ChroShell::tool_detail_card`].
fn structured_value_segments(value: &serde_json::Value) -> Vec<(String, SegmentJoin)> {
    match value {
        serde_json::Value::Object(values) if !values.is_empty() => values
            .iter()
            .flat_map(|(key, value)| {
                let mut parts = new_line(key);
                parts.extend(structured_value_segments(value));
                parts
            })
            .collect(),
        serde_json::Value::Array(values) if !values.is_empty() => {
            values.iter().flat_map(structured_value_segments).collect()
        }
        serde_json::Value::String(text) => {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(text.trim()) {
                if parsed.is_object() || parsed.is_array() {
                    return structured_value_segments(&parsed);
                }
            }
            if let Some((heading, rest)) = text.split_once('\n') {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(rest.trim()) {
                    if parsed.is_object() || parsed.is_array() {
                        let mut parts = new_line(heading);
                        parts.extend(structured_value_segments(&parsed));
                        return parts;
                    }
                }
            }
            new_line(&pretty_json(value))
        }
        _ => new_line(&pretty_json(value)),
    }
}

fn tool_detail_card_segments(
    action: &backend_protocol::ActionType,
    detail: &str,
    locale: Locale,
) -> Vec<(String, SegmentJoin)> {
    if let backend_protocol::ActionType::FileEdit { path, changes } = action {
        return file_edit_card_segments(path, changes, locale);
    }
    if let backend_protocol::ActionType::TodoManagement { todos, .. } = action {
        let mut segments = new_line(plan::title(locale));
        for todo in todos {
            segments.extend(new_line(&todo.content));
        }
        return segments;
    }
    if let backend_protocol::ActionType::Tool {
        arguments, result, ..
    } = action
    {
        let mut segments = Vec::new();
        if let Some(arguments) = arguments {
            segments.extend(new_line(locale.original_text(T::ArgumentsLabel)));
            segments.extend(structured_value_segments(arguments));
        }
        if let Some(result) = result {
            segments.extend(new_line(locale.original_text(T::ResultLabel)));
            segments.extend(structured_value_segments(&result.value));
        }
        return segments;
    }
    let backend_protocol::ActionType::CommandRun {
        command, result, ..
    } = action
    else {
        return new_line(detail);
    };
    let (command_text, _) = shell_command_text(command);
    let mut segments = new_line(&command_text);
    let output = result
        .as_ref()
        .and_then(|result| result.output.as_deref())
        .map(str::trim_end);
    if let Some(output) = output {
        segments.extend(new_line(if output.trim().is_empty() {
            locale.original_text(T::EmptyCommandOutput)
        } else {
            output
        }));
    }
    if let Some(status) = result
        .as_ref()
        .and_then(|result| result.exit_status.as_ref())
    {
        let text = match status {
            backend_protocol::CommandExitStatus::ExitCode { code } => locale
                .original_text(T::CommandExitCodeLabel)
                .replace("{code}", &code.to_string()),
            backend_protocol::CommandExitStatus::Success { success } => locale
                .original_text(if *success {
                    T::StatusSuccess
                } else {
                    T::StatusFailed
                })
                .to_string(),
        };
        segments.extend(new_line(&text));
    }
    segments
}

fn conversation_task_checkbox(checked: bool) -> AnyElement {
    let boxed = div()
        .size(px(15.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_center();
    if checked {
        boxed
            .bg(p::blue())
            .child(icon("check", 9.0, p::primary_foreground()))
            .into_any_element()
    } else {
        boxed.border_1().border_color(p::muted()).into_any_element()
    }
}

impl ConversationMessageNavView {
    fn sync(
        &mut self,
        state: ListState,
        items: Arc<Vec<ConversationNavTurn>>,
        cx: &mut Context<Self>,
    ) {
        sync_nav_projection(&mut self.state, &mut self.items, state, items, cx);
    }

    fn hover_tick(&mut self, index: usize, hovered: bool, cx: &mut Context<Self>) {
        let next = if hovered {
            Some(index)
        } else if self.hovered_tick == Some(index) {
            None
        } else {
            self.hovered_tick
        };
        if next != self.hovered_tick {
            self.hovered_tick = next;
            cx.notify();
        }
    }

    fn hover_card(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.card_hovered != hovered {
            self.card_hovered = hovered;
            cx.notify();
        }
    }
}

// Called during parent construction: the nav is embedded uncached and is
// rendered immediately with this projection in the current frame.
fn sync_nav_projection<V: 'static>(
    current_state: &mut ListState,
    current_items: &mut Arc<Vec<ConversationNavTurn>>,
    state: ListState,
    items: Arc<Vec<ConversationNavTurn>>,
    _cx: &mut Context<V>,
) {
    *current_state = state;
    *current_items = items;
}

/// The rail's hit column. Ticks start `RAIL_TICK_INSET` into it, and the
/// preview card begins at its right edge, so the pointer can travel from a
/// tick onto the card without crossing a gap.
const RAIL_HIT_WIDTH: f32 = 44.0;
/// The hit column's offset from the transcript's left edge.
const RAIL_LEFT: f32 = 9.0;
const RAIL_TICK_INSET: f32 = 8.0;
const RAIL_CARD_WIDTH: f32 = 320.0;
const RAIL_CARD_LINE_HEIGHT: f32 = 20.0;
const RAIL_CARD_PREVIEW_LINES: f32 = 3.0;
/// The share of the transcript's height the rail may take before its ticks
/// close up.
const RAIL_HEIGHT_SHARE: f32 = 0.8;
/// Tick ink, as alphas of the text colour: resting, in view, previewed.
const RAIL_TICK_ALPHA: f32 = 0.18;
const RAIL_TICK_VISIBLE_ALPHA: f32 = 0.6;

impl Render for ConversationMessageNavView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = self.state.viewport_bounds();
        if !scrolling::rail_fits_gutter(
            f32::from(viewport.size.width),
            CONTENT_MAX_WIDTH,
            RAIL_LEFT + RAIL_HIT_WIDTH,
        ) {
            self.hovered_tick = None;
            self.previewed = None;
            self.card_hovered = false;
            return div().into_any_element();
        }
        let tab_id = self.tab_id;
        let count = self.items.len();
        let top_row = self
            .state
            .logical_scroll_top()
            .item_ix
            .min(self.state.item_count().saturating_sub(1));
        let viewport_height = f32::from(viewport.size.height);
        let header_frame = self.shell.upgrade().and_then(|shell| {
            shell
                .read(cx)
                .conversation_views
                .list_views
                .borrow()
                .get(&tab_id)
                .map(|view| view.read(cx).header_frame.clone())
        });
        let headers = self
            .items
            .iter()
            .map(|turn| {
                let top = header_frame
                    .as_ref()
                    .and_then(|frame| frame.headers.borrow().get(&turn.row).copied())
                    .map(|bounds| f32::from(bounds.top() - viewport.top()))
                    .unwrap_or(if turn.row < top_row {
                        f32::NEG_INFINITY
                    } else {
                        f32::INFINITY
                    });
                (turn.row, top)
            })
            .collect::<Vec<_>>();
        let visible = scrolling::visible_turns(&headers, viewport_height);
        let pitch = scrolling::rail_pitch(count, viewport_height * RAIL_HEIGHT_SHARE);

        self.hovered_tick = self.hovered_tick.filter(|index| *index < count);
        let previewed = self
            .hovered_tick
            .or(self.previewed.filter(|_| self.card_hovered))
            .filter(|index| *index < count);
        self.previewed = previewed;

        let now = ShellHost::now(cx);
        let motion = crate::motion::Motion::new(150, ui_standard_ease);
        self.tick_motion.truncate(count);
        let mut animating = false;
        let values = (0..count)
            .map(|index| {
                let alpha = if previewed == Some(index) {
                    1.0
                } else if visible[index] {
                    RAIL_TICK_VISIBLE_ALPHA
                } else {
                    RAIL_TICK_ALPHA
                };
                let target = [scrolling::rail_tick_width(index, self.hovered_tick), alpha];
                if index == self.tick_motion.len() {
                    self.tick_motion
                        .push(crate::motion::ValueTween::new(target, motion, now));
                }
                let tween = &mut self.tick_motion[index];
                tween.retarget(target, motion, now);
                animating |= tween.is_animating(now);
                tween.value(now)
            })
            .collect::<Vec<_>>();
        if animating {
            let view = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = view.update(cx, |_, cx| cx.notify());
            });
        }
        let scale = window.scale_factor();
        let geometry_key = (count, pitch.to_bits(), scale.to_bits());
        if self
            .tick_geometry
            .as_ref()
            .is_none_or(|(n, p, s, _)| (*n, *p, *s) != geometry_key)
        {
            // Match flex's accumulation in physical pixels, including at fractional scale.
            let mut physical = 0.0;
            let mut offsets = Vec::with_capacity(count + 1);
            offsets.push(0.0);
            for _ in 0..count {
                physical += pitch * scale;
                offsets.push(physical / scale);
            }
            self.tick_geometry = Some((count, pitch.to_bits(), scale.to_bits(), Arc::new(offsets)));
        }
        let offsets = self.tick_geometry.as_ref().unwrap().3.clone();
        let rail_height = *offsets.last().unwrap_or(&0.0);
        let rail_bounds: Rc<Cell<Bounds<Pixels>>> = Rc::default();
        let measured = rail_bounds.clone();
        let ink = p::text();
        let ticks = gpui::canvas(
            move |bounds, _, _| {
                measured.set(bounds);
            },
            move |bounds, _, window, _| {
                let clip = window.content_mask().bounds;
                for turns in scrolling::rail_marks(count, pitch) {
                    // A shared mark shows its strongest turn: in view, hovered.
                    let [width, alpha] = values[turns.clone()]
                        .iter()
                        .fold([0.0_f32; 2], |[w, a], [vw, va]| [w.max(*vw), a.max(*va)]);
                    let mut color = ink;
                    color.a *= alpha;
                    let span = offsets[turns.end] - offsets[turns.start];
                    let y = offsets[turns.start] + (span - scrolling::RAIL_TICK_HEIGHT) * 0.5;
                    let rect = Bounds::new(
                        bounds.origin + point(px(RAIL_TICK_INSET), px(y)),
                        size(px(width), px(scrolling::RAIL_TICK_HEIGHT)),
                    );
                    if rect.intersects(&clip) {
                        window.paint_quad(
                            gpui::fill(rect, color)
                                .corner_radii(px(scrolling::RAIL_TICK_HEIGHT * 0.5)),
                        );
                    }
                }
            },
        )
        .size_full();

        let card = self.presence.render(
            format!("conversation-nav-card-{tab_id}"),
            previewed.map(|index| (index, self.items[index].clone())),
            POPUP_DURATION,
            |(index, turn)| {
                let row = turn.row;
                let shell = self.shell.clone();
                let preview = turn.reply_preview();
                let card = div()
                    .id(SharedString::from(format!(
                        "conversation-nav-card-body-{tab_id}"
                    )))
                    .w(px(RAIL_CARD_WIDTH))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .px(px(10.0))
                    .py(px(10.0))
                    .rounded(px(14.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .shadow_md()
                    .text_size(px(13.0))
                    .line_height(px(RAIL_CARD_LINE_HEIGHT))
                    .cursor_pointer()
                    .on_hover(cx.listener(|view, hovered: &bool, _window, cx| {
                        view.hover_card(*hovered, cx);
                    }))
                    .on_click(move |event: &ClickEvent, _window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            let _ = shell.update(cx, |shell, cx| {
                                shell.navigate_conversation_row(tab_id, row, cx);
                            });
                        }
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(p::text())
                            .child(turn.prompt.clone()),
                    )
                    .when(!preview.is_empty(), |card| {
                        // Each block wraps on its own, so the preview is cut
                        // at whole lines by height rather than clamped per block.
                        card.child(
                            div()
                                .max_h(px(RAIL_CARD_LINE_HEIGHT * RAIL_CARD_PREVIEW_LINES))
                                .overflow_hidden()
                                .text_color(p::muted())
                                .children(
                                    preview
                                        .lines()
                                        .map(|line| div().child(line.to_string()))
                                        .collect::<Vec<_>>(),
                                ),
                        )
                    })
                    .popup_motion(PopupSide::Right);
                // A zero-height anchor on the tick's centre line: the card is
                // centred on it whatever its height, and glides between ticks.
                div()
                    .absolute()
                    .left(px(RAIL_HIT_WIDTH))
                    .h(px(0.0))
                    .flex()
                    .items_center()
                    .child(card)
                    .tween(
                        SharedString::from(format!("conversation-nav-card-top-{tab_id}")),
                        (index as f32 + 0.5) * pitch,
                        |anchor, top| anchor.top(px(top)),
                    )
                    .into_any_element()
            },
        );

        // A full-height column without handlers, so only the rail itself
        // takes the pointer; it centres the rail on the transcript.
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(RAIL_LEFT))
            .flex()
            .flex_col()
            .justify_center()
            .child(
                div()
                    .id(SharedString::from(format!(
                        "conversation-message-rail-{tab_id}"
                    )))
                    .relative()
                    .w(px(RAIL_HIT_WIDTH))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .h(px(rail_height))
                    .cursor_pointer()
                    .on_mouse_move(cx.listener({
                        let rail_bounds = rail_bounds.clone();
                        move |view, event: &MouseMoveEvent, _, cx| {
                            let local = f32::from(event.position.y - rail_bounds.get().top());
                            let next = scrolling::rail_tick_at(count, pitch, local);
                            if view.hovered_tick != next {
                                if let Some(old) = view.hovered_tick {
                                    view.hover_tick(old, false, cx);
                                }
                                if let Some(next) = next {
                                    view.hover_tick(next, true, cx);
                                }
                            }
                        }
                    }))
                    .on_hover(cx.listener(|view, hovered: &bool, _, cx| {
                        if !hovered {
                            if let Some(old) = view.hovered_tick {
                                view.hover_tick(old, false, cx);
                            }
                        }
                    }))
                    .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                        if event.standard_click() {
                            if let Some(index) = scrolling::rail_tick_at(
                                count,
                                pitch,
                                f32::from(event.position().y - rail_bounds.get().top()),
                            ) {
                                cx.stop_propagation();
                                let row = view.items[index].row;
                                let _ = view.shell.update(cx, |shell, cx| {
                                    shell.navigate_conversation_row(tab_id, row, cx)
                                });
                            }
                        }
                    }))
                    .child(ticks)
                    .children(card),
            )
            .into_any_element()
    }
}

impl ChroShell {
    pub(super) fn conversation_render_counts(&self, cx: &App) -> Vec<(String, u64)> {
        self.conversation_views
            .list_views
            .borrow()
            .iter()
            .map(|(key, view)| (format!("TranscriptList({key:?})"), view.read(cx).renders))
            .chain([(
                "ConversationProjections".to_owned(),
                self.conversation_views.row_projection_builds.get(),
            )])
            .collect()
    }
    pub(super) fn transcript_fixture_state(&self, cx: &App) -> Option<ListState> {
        let tab = self.active_surface_tab()?;
        self.conversation_views
            .list_views
            .borrow()
            .get(&tab.id)
            .map(|view| view.read(cx).state.clone())
    }
    pub(super) fn prepare_transcript_scroll_fixture(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_surface_tab().map(|tab| tab.id) {
            self.conversation_views.follow_bottom.insert(tab, false);
            self.conversation_views.latest_prompt_landing.remove(&tab);
            if let Some(view) = self
                .conversation_views
                .list_views
                .borrow()
                .get(&tab)
                .cloned()
            {
                view.update(cx, |view, cx| {
                    view.state.scroll_to(ListOffset {
                        item_ix: view.state.item_count() / 2,
                        offset_in_item: Pixels::ZERO,
                    });
                    cx.notify();
                });
            }
        }
    }
    pub(super) fn conversation_fixture_geometry(
        &self,
        cx: &App,
    ) -> Option<(gpui::Bounds<Pixels>, f32)> {
        let tab = self.active_surface_tab()?;
        let views = self.conversation_views.list_views.borrow();
        let state = &views.get(&tab.id)?.read(cx).state;
        Some((
            state.viewport_bounds(),
            f32::from(-state.scroll_px_offset_for_scrollbar().y),
        ))
    }
    pub(super) fn conversation_fixture_synced(&self, cx: &App) -> bool {
        let Some(tab) = self.active_surface_tab() else {
            return false;
        };
        let entries = self.projected_conversation_entries(tab.id, cx);
        let expected =
            ConversationListContent(self.cached_rich_conversation_rows(tab.id, &entries, true, cx));
        self.conversation_views
            .list_views
            .borrow()
            .get(&tab.id)
            .is_some_and(|view| view.read(cx).last_rendered_content.as_ref() == Some(&expected))
    }
    pub(super) fn session_content(&self, tab: &Tab, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .when(!self.is_edge(), |surface| {
                let bounds = self.session_header_bounds.clone();
                let tab_id = tab.id;
                surface.child(
                    div()
                        .relative()
                        .w_full()
                        .flex_none()
                        .child(self.region(
                            regions::Region::SessionHeader(tab.id),
                            gpui::StyleRefinement::default().w_full().flex_none(),
                            cx,
                        ))
                        // Measured out here, every frame: the header itself
                        // is a cached region that does not repaint when its
                        // pane moves, and the session menu hangs from it.
                        .child(
                            canvas(
                                move |measured, _, _| {
                                    bounds.borrow_mut().insert(tab_id, measured);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        ),
                )
            })
            .child(
                self.region(
                    regions::Region::Transcript(tab.id),
                    gpui::StyleRefinement::default()
                        .flex_1()
                        .min_h_0()
                        .size_full(),
                    cx,
                ),
            )
            .child(self.region(
                regions::Region::Composer(tab.id),
                gpui::StyleRefinement::default().w_full().flex_none(),
                cx,
            ))
            .into_any_element()
    }

    pub(super) fn session_transcript(&self, tab: &Tab, cx: &mut Context<Self>) -> AnyElement {
        let entries = self.projected_conversation_entries(tab.id, cx);
        let task_id = self.task_id_for_tab(tab.id);
        let stream_state = match &tab.kind {
            TabKind::Session {
                task_id: Some(task_id),
                ..
            } => self.conversation_model.read(cx).stream(*task_id).cloned(),
            _ => None,
        };
        let stream_error = match &stream_state {
            Some(ConversationStreamState::Error(error)) => Some(error.clone()),
            Some(ConversationStreamState::HistoryLoadFailed) => {
                Some(self.text(T::ConversationHistoryLoadFailed).to_string())
            }
            _ => None,
        };
        let stream_placeholder = if !entries.is_empty() {
            None
        } else if let Some(error) = stream_error {
            Some(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .max_w(px(520.0))
                            .text_center()
                            .text_size(px(13.0))
                            .text_color(p::muted())
                            .child(error)
                            .when(self.has_more_conversation_history(tab.id, cx), |panel| {
                                panel.child(self.conversation_history_loader(tab.id, cx))
                            }),
                    )
                    .into_any_element(),
            )
        } else if task_id.is_some_and(|task| self.conversation_history_settling(task, cx)) {
            Some(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(crate::icons::spinner(24.0, p::muted()))
                    .into_any_element(),
            )
        } else {
            None
        };
        let conversation = if let Some(placeholder) = stream_placeholder {
            placeholder
        } else {
            self.rich_conversation(tab.id, &entries, cx)
        };
        let conversation_find = self.conversation_find_bar(tab.id, cx);
        let message_nav = self.conversation_message_nav(tab.id, cx);
        let conversation_surface = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(conversation)
            .when_some(conversation_find, |surface, find| surface.child(find))
            .when_some(message_nav, |surface, nav| surface.child(nav));
        conversation_surface.into_any_element()
    }

    pub(super) fn conversation_find_bar(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.conversation_views.find.get(&tab_id)?;
        if !state.open {
            return None;
        }
        let input = self.conversation_views.find_inputs.get(&tab_id)?.clone();
        let match_label = (!state.query.trim().is_empty()).then(|| {
            format!(
                "{}/{}",
                if state.matches.is_empty() {
                    0
                } else {
                    state.active_index + 1
                },
                state.matches.len()
            )
        });
        let previous_shell = cx.weak_entity();
        let next_shell = cx.weak_entity();
        let close_shell = cx.weak_entity();
        Some(
            input_chrome(&input, cx)
                .id(SharedString::from(format!("conversation-find-{tab_id}")))
                .absolute()
                .top(px(8.0))
                .right(px(12.0))
                .h(px(38.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .pl(px(9.0))
                .pr(px(5.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .shadow_md()
                .child(icon("search", 14.0, p::muted()))
                .child(
                    div()
                        .w(px(190.0))
                        .min_w_0()
                        .text_size(px(12.0))
                        .child(AnyView::from(input)),
                )
                .when_some(match_label, |bar, label| {
                    bar.child(
                        div()
                            .min_w(px(34.0))
                            .text_center()
                            .text_size(px(10.5))
                            .text_color(p::muted())
                            .child(label),
                    )
                })
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "conversation-find-prev-{tab_id}"
                        )))
                        .size(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(move |event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                let _ = previous_shell.update(cx, |shell, cx| {
                                    shell.step_conversation_find(tab_id, -1, cx);
                                });
                            }
                        })
                        .child(icon("arrow-up", 13.0, p::muted())),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "conversation-find-next-{tab_id}"
                        )))
                        .size(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(move |event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                let _ = next_shell.update(cx, |shell, cx| {
                                    shell.step_conversation_find(tab_id, 1, cx);
                                });
                            }
                        })
                        .child(icon("arrow-down", 13.0, p::muted())),
                )
                .child(
                    div()
                        .id(SharedString::from(format!(
                            "conversation-find-close-{tab_id}"
                        )))
                        .size(px(26.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .on_click(move |event: &ClickEvent, window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                let _ = close_shell.update(cx, |shell, cx| {
                                    shell.close_conversation_find(tab_id, window, cx);
                                });
                            }
                        })
                        .child(icon("x", 13.0, p::muted())),
                )
                .into_any_element(),
        )
    }

    pub(super) fn conversation_message_nav(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let items = self.conversation_nav_items(tab_id, cx);
        if items.len() < 2 {
            return None;
        }
        let total = self.conversation_total_rows(tab_id, cx);
        let state = self.active_conversation_list_state(
            tab_id,
            total,
            self.conversation_anchor_active(tab_id, cx),
        );
        let existing = self
            .conversation_views
            .message_nav_views
            .borrow()
            .get(&tab_id)
            .cloned();
        let view = if let Some(view) = existing {
            view.update(cx, |view, cx| view.sync(state, items, cx));
            view
        } else {
            let shell = cx.weak_entity();
            let view = cx.new(|cx| ConversationMessageNavView {
                tick_motion: Vec::new(),
                tick_geometry: None,
                presence: SurfaceStore::new(ShellHost::clock(cx)),
                tab_id,
                shell,
                state,
                items,
                hovered_tick: None,
                card_hovered: false,
                previewed: None,
            });
            self.conversation_views
                .message_nav_views
                .borrow_mut()
                .insert(tab_id, view.clone());
            view
        };
        Some(AnyView::from(view).into_any_element())
    }

    /// The session's header row above its transcript: icon, title (click to
    /// rename) and the session's controls. It owns the session's single title
    /// editor; a double-click on the tab starts the same edit here.
    pub(super) fn session_header(&self, tab: &Tab, cx: &mut Context<Self>) -> AnyElement {
        let task_id = match tab.kind {
            TabKind::Session {
                task_id: Some(task_id),
                ..
            } => Some(task_id),
            _ => None,
        };
        div()
            .min_h(px(SESSION_HEADER_HEIGHT))
            .flex_none()
            .flex()
            .items_center()
            .font(p::workspace_font())
            .gap(px(8.0))
            .px(px(SESSION_HEADER_PADDING_X))
            .py(px(6.0))
            .when_some(
                task_id.filter(|_| crate::session_icons::enabled(&self.draft_ui_state)),
                |header, id| header.child(self.session_icon_button(id, "header", cx)),
            )
            .child(match task_id {
                Some(task_id) => self.session_title(tab, task_id, cx),
                None => div().flex_1().into_any_element(),
            })
            .child(self.automation_schedule_chip(task_id, cx))
            .map(
                |header| match self.remote_host_header_chip(tab.id, task_id, cx) {
                    // A session on a remote host never moves: its host takes
                    // the place of the location controls.
                    Some(host) => header.child(host),
                    None => header
                        .child(self.cloud_session_location_control(tab.id, task_id, cx))
                        .child(self.cloud_machine_control(task_id, cx)),
                },
            )
            .when_some(task_id, |header, task_id| {
                header.child(self.session_header_menu_button(tab.id, task_id, cx))
            })
            .into_any_element()
    }

    /// The `⋯` at the end of the header: the session menu, as on the
    /// session's sidebar row.
    fn session_header_menu_button(
        &self,
        tab_id: TabId,
        task_id: TaskId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!("session-header-menu-{tab_id}")))
            .flex_none()
            .size(px(SESSION_HEADER_MENU_BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()))
            .tooltip_text(cx, self.text(T::MoreActions), ui_core::MOTION.tooltip_delay)
            .on_click(
                cx.surface_listener(move |shell, event: &ClickEvent, window, cx| {
                    if event.standard_click() {
                        cx.stop_propagation();
                        shell.toggle_session_header_menu(tab_id, task_id, window, cx);
                    }
                }),
            )
            .child(icon("ellipsis", 14.0, p::muted()))
            .into_any_element()
    }

    /// The header's title: the editor while renaming, otherwise the title,
    /// which starts a rename on click.
    fn session_title(&self, tab: &Tab, task_id: TaskId, cx: &mut Context<Self>) -> AnyElement {
        let input = (self.session_ui.title_editing == Some(task_id))
            .then(|| self.session_ui.title_edit_inputs.get(&task_id).cloned())
            .flatten();
        if let Some(input) = input {
            let pending = self.session_ui.title_saves.contains_key(&task_id);
            let error = self.session_ui.title_save_errors.get(&task_id).cloned();
            return div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    // Edited in place: the same rounded pill, padding and type
                    // as the title it replaces, so nothing moves when the edit
                    // starts. The caret and selection mark the edit; no ring.
                    div()
                        .id(("session-title-input", input.entity_id()))
                        .track_focus(&input.read(cx).focus_handle())
                        .w_full()
                        .h(px(26.0))
                        .px(px(6.0))
                        .rounded(px(6.0))
                        .bg(p::hover())
                        .when(error.is_some(), |field| {
                            field.border_1().border_color(p::deleted())
                        })
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p::text())
                        .when(pending, |field| field.opacity(0.65))
                        .child(div().flex_1().min_w_0().child(input))
                        .when(pending, |field| {
                            field.child(crate::icons::spinner(11.0, p::muted()))
                        }),
                )
                .when_some(error, |field, error| {
                    field.child(
                        div()
                            .truncate()
                            .text_size(px(11.0))
                            .text_color(p::deleted())
                            .child(if error.is_empty() {
                                self.text(T::PreferencesSaveErrorTitle).to_string()
                            } else {
                                error
                            }),
                    )
                })
                .into_any_element();
        }
        let group = SharedString::from(format!("session-title-{}", tab.id));
        div()
            .id(group.clone())
            .group(group.clone())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .child(
                div()
                    .id(SharedString::from(format!("session-title-text-{}", tab.id)))
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .h(px(26.0))
                    .px(px(6.0))
                    .rounded(px(6.0))
                    .cursor_text()
                    .hover(|style| style.bg(p::hover()))
                    .tooltip_text(
                        cx,
                        self.text(T::SessionTitleRename),
                        ui_core::MOTION.tooltip_dense_delay,
                    )
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        shell.begin_title_edit(task_id, window, cx)
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p::text())
                            .child(tab.title.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .opacity(0.0)
                            .group_hover(group, |style| style.opacity(0.6))
                            .child(icon("pencil", 12.0, p::muted())),
                    ),
            )
            .into_any_element()
    }

    /// The single source of truth for everything the conversation surface
    /// derives: rendered rows, row counts, find/search rows, message nav and
    /// the accessibility log. An in-flight prompt is projected as a display
    /// entry here so it renders exactly like the message the backend will echo
    /// back, rather than through a second transcript representation.
    pub(super) fn projected_conversation_entries(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Arc<Vec<backend_protocol::DisplayEntry>> {
        // History loading already limits what the service materializes. The
        // previous visibility filter retained every loaded run, so all entries
        // in this snapshot remain visible as new turns arrive. A new session's
        // tab has no task until the backend accepts the prompt (worktree
        // creation can take seconds); its prompt still projects so the tab
        // shows the sent message instead of the empty launcher copy.
        let task_id = self.task_id_for_tab(tab_id);
        let source = self.conversation_model.read(cx).snapshot(task_id);
        let pending = self.pending_optimistic_entry(tab_id, &source, cx);
        if task_id.is_none() && pending.is_none() {
            self.conversation_views
                .entry_projections
                .borrow_mut()
                .remove(&tab_id);
            return source;
        }
        self.conversation_views
            .entry_projections
            .borrow_mut()
            .entry(tab_id)
            .or_default()
            .project(source, pending)
    }

    /// The first loaded entry the tab's transcript shows. A session card
    /// shows only its last turns; every other surface shows the whole loaded
    /// transcript. Rendering, list sizing, find and history paging all read
    /// this one window, so they agree on which rows exist.
    fn conversation_window_start(
        &self,
        tab_id: TabId,
        entries: &[backend_protocol::DisplayEntry],
    ) -> usize {
        if self.card_surface(tab_id).is_some() {
            crate::inbox::conversation_tail_start(entries, crate::inbox::CARD_CONVERSATION_TURNS)
        } else {
            0
        }
    }

    pub(super) fn has_more_conversation_history(&self, tab_id: TabId, cx: &App) -> bool {
        let Some(task_id) = self.task_id_for_tab(tab_id) else {
            return false;
        };
        let entries = self.projected_conversation_entries(tab_id, cx);
        crate::inbox::view_loads_earlier_history(
            self.conversation_window_start(tab_id, &entries),
            self.api.conversation_history_progress(task_id).0,
        )
    }

    pub(super) fn reveal_older_history_runs(
        &mut self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.has_more_conversation_history(tab_id, cx) {
            return false;
        }
        let Some(task_id) = self.task_id_for_tab(tab_id) else {
            return false;
        };
        if self.api.conversation_history_progress(task_id).1 {
            return false;
        }
        let retry = matches!(
            self.conversation_model.read(cx).stream(task_id),
            Some(ConversationStreamState::Error(_) | ConversationStreamState::HistoryLoadFailed)
        );
        let previous_total = self.conversation_total_rows(tab_id, cx);
        let previous_scroll_top = self
            .active_conversation_list_state(
                tab_id,
                previous_total,
                self.conversation_anchor_active(tab_id, cx),
            )
            .logical_scroll_top();
        let history_limit = self
            .conversation_views
            .history_run_limits
            .entry(tab_id)
            .or_insert(INITIAL_HISTORY_RUN_COUNT);
        if !retry {
            *history_limit = (*history_limit)
                .max(self.api.loaded_conversation_history_count(task_id))
                + HISTORY_RUN_PAGE_SIZE;
        }
        let history_limit = *history_limit;
        self.api
            .request_conversation_history_limit(task_id, history_limit);
        let next_total = self.conversation_total_rows(tab_id, cx);
        let added_rows = next_total.saturating_sub(previous_total);
        self.conversation_views.follow_bottom.insert(tab_id, false);
        self.recompute_conversation_find(tab_id, cx);
        if added_rows > 0 {
            self.sync_conversation_list_state(tab_id, next_total, true);
        } else {
            self.conversation_views.history_anchors.insert(
                tab_id,
                ConversationHistoryAnchor {
                    scroll_top: previous_scroll_top,
                    previous_total,
                },
            );
        }
        cx.notify();
        true
    }

    pub(super) fn conversation_list_state(&self, tab_id: TabId, total: usize) -> ListState {
        self.sync_conversation_list_state(tab_id, total, false)
    }

    pub(super) fn remember_session_scroll(&self, tab_id: TabId) {
        let Some(task_id) = self.task_id_for_tab(tab_id) else {
            return;
        };
        let states = self.conversation_views.list_states.borrow();
        let Some(state) = states.get(&tab_id).filter(|state| state.item_count() > 0) else {
            return;
        };
        save_session_scroll(
            task_id,
            SavedSessionScroll {
                offset: state.logical_scroll_top(),
                following: self
                    .conversation_views
                    .follow_bottom
                    .get(&tab_id)
                    .copied()
                    .unwrap_or(true),
                history_limit: self
                    .conversation_views
                    .history_run_limits
                    .get(&tab_id)
                    .copied()
                    .unwrap_or(3),
            },
        );
    }

    pub(super) fn restore_session_scroll(&mut self, tab_id: TabId, task_id: TaskId) {
        if self
            .conversation_views
            .list_states
            .borrow()
            .contains_key(&tab_id)
        {
            return;
        }
        if let Some(saved) = saved_session_scroll(task_id) {
            self.conversation_views
                .follow_bottom
                .insert(tab_id, saved.following);
            self.conversation_views
                .history_run_limits
                .insert(tab_id, saved.history_limit);
            self.conversation_views
                .pending_scroll_restore
                .borrow_mut()
                .insert(tab_id, saved);
        }
    }

    /// Whether the transcript's first replay is still arriving: its stream is
    /// loading, its initial history window is replaying, or its automation
    /// timeline (laid out once, with its run dividers) is not in yet.
    fn conversation_history_settling(&self, task_id: TaskId, cx: &App) -> bool {
        matches!(
            self.conversation_model.read(cx).stream(task_id),
            Some(ConversationStreamState::Loading)
        ) || self.api.conversation_history_initial_loading(task_id)
            || self.session_timeline_loading(task_id)
    }

    /// Shows the newest prompt of a session the reader switched to at the top
    /// of the transcript, with the start of its answer below it. The list
    /// clamps a short newest turn to the bottom, so short sessions still end at
    /// their tail. The landing is re-applied while the first replay arrives
    /// and ends once it settles or the reader moves the transcript.
    pub(super) fn land_on_latest_prompt(&mut self, tab_id: TabId, cx: &App) {
        self.conversation_views
            .pending_scroll_restore
            .borrow_mut()
            .remove(&tab_id);
        self.conversation_views.latest_prompt_landing.insert(tab_id);
        self.apply_latest_prompt_landing(tab_id, cx);
    }

    pub(super) fn end_latest_prompt_landing(&mut self, tab_id: TabId) {
        self.conversation_views
            .latest_prompt_landing
            .remove(&tab_id);
    }

    pub(super) fn apply_latest_prompt_landings(&mut self, cx: &App) {
        let tabs = self
            .conversation_views
            .latest_prompt_landing
            .iter()
            .copied()
            .collect::<Vec<_>>();
        for tab_id in tabs {
            self.apply_latest_prompt_landing(tab_id, cx);
        }
    }

    fn apply_latest_prompt_landing(&mut self, tab_id: TabId, cx: &App) {
        let Some(task_id) = self.task_id_for_tab(tab_id) else {
            self.end_latest_prompt_landing(tab_id);
            return;
        };
        let rows = self.cached_rich_conversation_rows(
            tab_id,
            &self.projected_conversation_entries(tab_id, cx),
            true,
            cx,
        );
        if let Some(row) = scrolling::latest_prompt_row(
            rows.iter()
                .map(|row| matches!(row.kind, RichConversationRowKind::User(_))),
        )
        .map(|row| turn_top_row(&rows, row))
        {
            self.conversation_views.follow_bottom.insert(tab_id, false);
            self.conversation_list_state(tab_id, rows.len())
                .scroll_to(ListOffset {
                    item_ix: row,
                    offset_in_item: Pixels::ZERO,
                });
        }
        if !self.conversation_history_settling(task_id, cx) {
            self.end_latest_prompt_landing(tab_id);
        }
    }

    pub(super) fn sync_conversation_list_state(
        &self,
        tab_id: TabId,
        total: usize,
        prepended: bool,
    ) -> ListState {
        let rows = self
            .conversation_views
            .row_projections
            .borrow()
            .get(&tab_id)
            .filter(|projection| projection.rows.len() == total)
            .map(|projection| projection.rows.clone());
        let previous_rows = self
            .conversation_views
            .list_rows
            .borrow()
            .get(&tab_id)
            .cloned();
        let change = previous_rows
            .as_ref()
            .zip(rows.as_ref())
            .and_then(|(previous, next)| {
                changed_slice_splice(previous.as_slice(), next.as_slice())
            });
        let sync = |states: &RefCell<HashMap<TabId, ListState>>, alignment| {
            let mut states = states.borrow_mut();
            let state = states.entry(tab_id).or_insert_with(|| {
                ListState::new(total, alignment, px(CONVERSATION_LIST_OVERDRAW))
            });
            let previous = state.item_count();
            if previous_rows
                .as_ref()
                .is_some_and(|rows| rows.len() == previous)
                && rows.is_some()
            {
                if let Some((removed, added)) = &change {
                    apply_row_splice(state, removed.clone(), *added);
                }
            } else if total > previous {
                let added = total - previous;
                if prepended {
                    state.splice(0..0, added);
                } else {
                    state.splice(previous..previous, added);
                }
            } else if total < previous {
                state.reset(total);
            }
            state.clone()
        };
        // Both lists lay out from the top: a transcript shorter than the
        // viewport starts under the header instead of hanging off the bottom
        // edge. Following the tail is explicit — every feed update pins a
        // following tab to the end — so opening a long session still lands on
        // the newest turn.
        let state = sync(&self.conversation_views.list_states, ListAlignment::Top);
        if total > 0 {
            if let Some(saved) = self
                .conversation_views
                .pending_scroll_restore
                .borrow_mut()
                .remove(&tab_id)
            {
                if !saved.following {
                    state.scroll_to(saved.offset);
                }
            }
        }
        sync(
            &self.conversation_views.anchored_list_states,
            ListAlignment::Top,
        );
        if let Some((removed, added)) = &change {
            // Structural edits shift every later row index in the registry;
            // content-only changes invalidate just their replaced range.
            let end = if removed.len() == *added {
                removed.end
            } else {
                previous_rows
                    .as_ref()
                    .map_or(total, |rows| rows.len().max(total))
            };
            if let Some(registry) = self
                .conversation_views
                .selection_registries
                .borrow()
                .get(&tab_id)
            {
                registry.borrow_mut().invalidate_rows(removed.start..end);
            }
        }
        if let Some(rows) = rows {
            self.conversation_views
                .list_rows
                .borrow_mut()
                .insert(tab_id, rows);
        } else {
            self.conversation_views
                .list_rows
                .borrow_mut()
                .remove(&tab_id);
        }
        state
    }

    fn active_conversation_list_state(
        &self,
        tab_id: TabId,
        total: usize,
        anchored: bool,
    ) -> ListState {
        self.sync_conversation_list_state(tab_id, total, false);
        if anchored {
            self.conversation_views
                .anchored_list_states
                .borrow()
                .get(&tab_id)
                .expect("anchored conversation state must be synchronized")
                .clone()
        } else {
            self.conversation_views
                .list_states
                .borrow()
                .get(&tab_id)
                .expect("conversation state must be synchronized")
                .clone()
        }
    }

    /// Scrolls the active tab's transcript for a navigation key pressed while
    /// nothing else holds focus, the way a browser scrolls the page.
    pub(super) fn scroll_active_conversation_for_key(
        &mut self,
        key: &str,
        modifiers: gpui::Modifiers,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.focus.is_focused(window) {
            return false;
        }
        let Some(tab_id) = self.workspace.layout.active_tab().map(|tab| tab.id) else {
            return false;
        };
        let view = self
            .conversation_views
            .list_views
            .borrow()
            .get(&tab_id)
            .cloned();
        let scrolled = view.is_some_and(|view| {
            view.update(cx, |view, cx| view.scroll_for_key(key, modifiers, cx))
        });
        if scrolled {
            self.end_latest_prompt_landing(tab_id);
        }
        scrolled
    }

    pub(super) fn begin_conversation_anchor(&mut self, tab_id: TabId) {
        self.end_latest_prompt_landing(tab_id);
        self.conversation_views.anchored_tabs.insert(tab_id);
        self.conversation_views.follow_bottom.insert(tab_id, true);
    }

    pub(super) fn end_conversation_anchor(&mut self, tab_id: TabId) {
        self.conversation_views.anchored_tabs.remove(&tab_id);
    }

    fn conversation_anchor_active(&self, tab_id: TabId, cx: &App) -> bool {
        self.conversation_views.anchored_tabs.contains(&tab_id) && self.tab_is_sending(tab_id, cx)
    }

    fn restore_conversation_history_anchor(&self, tab_id: TabId, offset: ListOffset) {
        if let Some(state) = self.conversation_views.list_states.borrow().get(&tab_id) {
            state.scroll_to(offset);
        }
        if let Some(state) = self
            .conversation_views
            .anchored_list_states
            .borrow()
            .get(&tab_id)
        {
            state.scroll_to(offset);
        }
    }

    fn pin_all_conversation_lists_to_bottom(&self, tab_id: TabId) {
        if let Some(state) = self.conversation_views.list_states.borrow().get(&tab_id) {
            pin_conversation_list_to_bottom(state);
        }
        if let Some(state) = self
            .conversation_views
            .anchored_list_states
            .borrow()
            .get(&tab_id)
        {
            state.scroll_to(ListOffset {
                item_ix: state.item_count(),
                offset_in_item: Pixels::ZERO,
            });
        }
    }

    pub(super) fn conversation_total_rows(&self, tab_id: TabId, cx: &App) -> usize {
        self.cached_rich_conversation_rows(
            tab_id,
            &self.projected_conversation_entries(tab_id, cx),
            true,
            cx,
        )
        .len()
    }

    pub(super) fn sync_conversation_list_states(&mut self, cx: &App) {
        let totals = self
            .surface_tabs()
            .into_iter()
            .filter(|tab| matches!(tab.kind, TabKind::Session { .. }))
            .map(|tab| (tab.id, self.conversation_total_rows(tab.id, cx)))
            .collect::<Vec<_>>();
        for (tab_id, total) in totals {
            let prepended = self
                .conversation_views
                .history_anchors
                .get(&tab_id)
                .is_some_and(|anchor| total > anchor.previous_total);
            self.sync_conversation_list_state(tab_id, total, prepended);
            if prepended {
                if let Some(anchor) = self.conversation_views.history_anchors.remove(&tab_id) {
                    self.restore_conversation_history_anchor(
                        tab_id,
                        ListOffset {
                            item_ix: anchor.scroll_top.item_ix + total - anchor.previous_total,
                            offset_in_item: anchor.scroll_top.offset_in_item,
                        },
                    );
                }
            }
        }
    }

    pub(super) fn force_conversation_to_bottom(&mut self, tab_id: TabId, cx: &App) {
        self.end_latest_prompt_landing(tab_id);
        let total = self.conversation_total_rows(tab_id, cx);
        self.conversation_list_state(tab_id, total);
        self.conversation_views.follow_bottom.insert(tab_id, true);
        self.pin_all_conversation_lists_to_bottom(tab_id);
    }

    pub(super) fn scroll_following_conversations_to_bottom(&self) {
        for (tab_id, state) in self.conversation_views.list_states.borrow().iter() {
            if self
                .conversation_views
                .follow_bottom
                .get(tab_id)
                .copied()
                .unwrap_or(true)
            {
                pin_conversation_list_to_bottom(state);
            }
        }
    }

    pub(super) fn update_conversation_scroll_state(
        &mut self,
        tab_id: TabId,
        top_pixels: f32,
        is_scrolled: bool,
        cx: &mut Context<Self>,
    ) {
        self.conversation_views
            .follow_bottom
            .insert(tab_id, !is_scrolled);
        self.remember_session_scroll(tab_id);
        let should_load_history = scrolling::near_history_start(top_pixels)
            && !self
                .conversation_views
                .history_anchors
                .contains_key(&tab_id)
            && self.has_more_conversation_history(tab_id, cx);
        if should_load_history {
            self.reveal_older_history_runs(tab_id, cx);
        } else {
            // Keep ordinary scrolling local to the conversation and its tiny
            // navigation rail; the workspace shell does not need to render.
            let nav = self
                .conversation_views
                .message_nav_views
                .borrow()
                .get(&tab_id)
                .cloned();
            if let Some(nav) = nav {
                nav.update(cx, |_nav, cx| cx.notify());
            }
        }
    }

    pub(super) fn conversation_fork_origin_native_entries(
        &self,
        edge: &ConversationForkOriginState,
        cx: &App,
    ) -> Vec<backend_protocol::DisplayEntry> {
        const MAX_INLINED_SOURCE_RUNS: usize = 5;

        let mut ordered_runs = self
            .sessions
            .read(cx)
            .task_runs()
            .get(&edge.source_task_id)
            .map(|state| state.runs().to_vec())
            .unwrap_or_default();
        ordered_runs.sort_by_key(|run| run.created_at);
        if let Some(anchor) = edge.anchor_run_id {
            let Some(anchor_index) = ordered_runs.iter().position(|run| run.id == anchor) else {
                return Vec::new();
            };
            ordered_runs.truncate(anchor_index + 1);
        }
        let keep_ids = ordered_runs
            .iter()
            .rev()
            .take(MAX_INLINED_SOURCE_RUNS)
            .map(|run| run.id)
            .collect::<HashSet<_>>();
        self.conversation_model
            .read(cx)
            .entries(edge.source_task_id)
            .iter()
            .filter(|entry| keep_ids.contains(&entry.run_id))
            .cloned()
            .collect()
    }

    pub(super) fn conversation_fork_origin_search_text(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Option<String> {
        let locale = self.locale();
        let task_id = self.task_id_for_tab(tab_id)?;
        let edge = conversation_fork_origin_state(
            self.sessions.read(cx).task_context_refs().get(&task_id)?,
        )?;
        if edge.source_task_id == task_id {
            return None;
        }
        let is_digest = edge.mode != "native";
        let mut parts = if is_digest {
            self.sessions
                .read(cx)
                .task_last_messages()
                .get(&edge.source_task_id)
                .into_iter()
                .flat_map(|exchange| [exchange.user.as_deref(), exchange.assistant.as_deref()])
                .flatten()
                .map(str::to_string)
                .collect::<Vec<_>>()
        } else {
            self.conversation_fork_origin_native_entries(&edge, cx)
                .iter()
                .map(|entry| display_entry_search_text(entry, locale))
                .collect::<Vec<_>>()
        };
        parts.push(
            if is_digest {
                self.text(T::ContinuedFromTaskSummary)
            } else {
                self.text(T::ContinuedFromTask)
            }
            .into(),
        );
        Some(parts.join("\n"))
    }

    pub(super) fn conversation_fork_origin(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let task_id = self.task_id_for_tab(tab_id)?;
        let edge = conversation_fork_origin_state(
            self.sessions.read(cx).task_context_refs().get(&task_id)?,
        )?;
        if edge.source_task_id == task_id {
            return None;
        }
        let source_title = edge
            .label
            .clone()
            .or_else(|| {
                self.sessions
                    .read(cx)
                    .backend_task(edge.source_task_id)
                    .map(|task| task.title.clone())
            })
            .unwrap_or_else(|| self.text(T::SessionSource).into());
        let is_digest = edge.mode != "native";

        let inherited = if is_digest {
            self.sessions
                .read(cx)
                .task_last_messages()
                .get(&edge.source_task_id)
                .cloned()
                .and_then(|exchange| {
                    (exchange.user.is_some() || exchange.assistant.is_some()).then(|| {
                        div()
                            .w_full()
                            .max_w(px(CONTENT_MAX_WIDTH))
                            .mx_auto()
                            .pb(px(8.0))
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .text_size(px(13.0))
                            .line_height(px(21.0))
                            .text_color(p::muted())
                            .when_some(exchange.user.clone(), |summary, user| {
                                summary.child(
                                    div()
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .child(self.selectable_styled_text(tab_id, &user)),
                                )
                            })
                            .when_some(exchange.assistant.clone(), |summary, assistant| {
                                summary.child(self.markdown_body(tab_id, &assistant, cx))
                            })
                            .into_any_element()
                    })
                })
        } else {
            let inherited_entries = self.conversation_fork_origin_native_entries(&edge, cx);
            (!inherited_entries.is_empty()).then(|| {
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .opacity(0.8)
                    .children(
                        backend_protocol::group_conversation_entries(&inherited_entries)
                            .iter()
                            .map(|group| self.rich_conversation_group(tab_id, group, false, cx)),
                    )
                    .into_any_element()
            })
        };

        let source_task_id = edge.source_task_id;
        let title_for_open = source_title.clone();
        let shell = cx.weak_entity();
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .when_some(inherited, |origin, inherited| origin.child(inherited))
                .child(
                    div()
                        .w_full()
                        .max_w(px(CONTENT_MAX_WIDTH))
                        .mx_auto()
                        .py(px(16.0))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(div().h(px(1.0)).flex_1().bg(p::card_border()))
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "conversation-fork-origin-{task_id}"
                                )))
                                .tooltip_text(
                                    cx,
                                    source_title.clone(),
                                    ui_core::MOTION.tooltip_delay,
                                )
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(13.0))
                                .text_color(p::blue())
                                .cursor_pointer()
                                .hover(|style| style.opacity(0.78))
                                .on_click(move |event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        let _ = shell.update(cx, |shell, cx| {
                                            shell.open_session(
                                                source_task_id,
                                                title_for_open.clone(),
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .child(icon("git-branch", 14.0, p::blue()))
                                .child(if is_digest {
                                    self.text(T::ContinuedFromTaskSummary)
                                } else {
                                    self.text(T::ContinuedFromTask)
                                }),
                        )
                        .child(div().h(px(1.0)).flex_1().bg(p::card_border())),
                )
                .into_any_element(),
        )
    }

    pub(super) fn conversation_history_loader(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shell = cx.weak_entity();
        let loading = self
            .task_id_for_tab(tab_id)
            .is_some_and(|task| self.api.conversation_history_progress(task).1);
        let failed = self.task_id_for_tab(tab_id).is_some_and(|task| {
            matches!(
                self.conversation_model.read(cx).stream(task),
                Some(
                    ConversationStreamState::Error(_) | ConversationStreamState::HistoryLoadFailed
                )
            )
        });
        div()
            .w_full()
            .pb(px(8.0))
            .flex()
            .justify_center()
            .child(
                div()
                    .id(SharedString::from(format!(
                        "load-earlier-conversation-{tab_id}"
                    )))
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(4.0))
                    .text_size(px(11.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(p::muted())
                    .opacity(if loading { 0.5 } else { 1.0 })
                    .when(!loading, |button| {
                        button
                            .cursor_pointer()
                            .hover(|style| style.bg(p::hover()).text_color(p::text()))
                    })
                    .on_click(move |event: &ClickEvent, _window, cx| {
                        if !event.standard_click() || loading {
                            return;
                        }
                        let _ = shell.update(cx, |shell, cx| {
                            shell.reveal_older_history_runs(tab_id, cx);
                        });
                    })
                    .child(self.text(crate::settings_policy::history_loader_copy(loading, failed))),
            )
            .into_any_element()
    }

    pub(super) fn notify_transcript_presentation(&mut self, cx: &mut Context<Self>) {
        // These maps are shared by this shell's transcript views. Publish to
        // their subscribers, while preserving accessibility/data preparation.
        let change = regions::RegionInvalidation::transcripts(
            self.conversation_views.list_views.borrow().keys().copied(),
        );
        if change.regions.is_empty() {
            cx.notify();
        } else {
            self.root_work.changed();
            cx.emit(change);
        }
    }

    fn conversation_list_view(
        &self,
        tab_id: TabId,
        state: ListState,
        content: ConversationListContent,
        mut presentation: ConversationListPresentation,
        cx: &mut Context<Self>,
    ) -> Entity<ConversationListView> {
        let existing = self
            .conversation_views
            .list_views
            .borrow()
            .get(&tab_id)
            .cloned();
        presentation.selection = self.conversation_views.selection(tab_id);
        if let Some(view) = existing {
            view.update(cx, |view, cx| {
                view.sync(state, content, presentation, cx);
            });
            return view;
        }
        let shell = cx.entity();
        let settings = self.settings.clone();
        let registry = self.conversation_views.selection_registry(tab_id);
        let view = cx.new(|cx| {
            let mut view = ConversationListView::new(
                tab_id,
                shell.downgrade(),
                state,
                content,
                registry,
                presentation,
                ShellHost::clock(cx),
            );
            // Model updates arrive before layout, so the cached transcript is
            // dirty in the same frame that synchronizes its row projection.
            view.subscriptions
                .push(cx.observe(&shell, |_, _, cx| cx.notify()));
            // The language, theme and fonts the rows draw with.
            view.subscriptions.push(
                cx.subscribe(&settings, |_, _, _: &settings::SettingsChanges, cx| {
                    cx.notify()
                }),
            );
            view.subscriptions.push(cx.subscribe(
                &shell,
                move |_, _, change: &regions::RegionInvalidation, cx| {
                    if change.all
                        || change
                            .regions
                            .contains(&regions::Region::Transcript(tab_id))
                    {
                        cx.notify();
                    }
                },
            ));
            view
        });
        self.conversation_views
            .list_views
            .borrow_mut()
            .insert(tab_id, view.clone());
        view
    }

    pub(super) fn rich_conversation(
        &self,
        tab_id: TabId,
        entries: &Arc<Vec<backend_protocol::DisplayEntry>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = self.cached_rich_conversation_rows(tab_id, entries, true, cx);
        let can_load_earlier = self.has_more_conversation_history(tab_id, cx);
        let active_find_row = self.active_conversation_find_row(tab_id);
        if rows.is_empty() {
            let origin = self.conversation_fork_origin(tab_id, cx);
            if origin.is_some() || can_load_earlier {
                return div()
                    .id(SharedString::from(format!("conversation-scroll-{tab_id}")))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(24.0))
                    .py(px(20.0))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(CONTENT_MAX_WIDTH))
                            .mx_auto()
                            .flex()
                            .flex_col()
                            .when_some(origin, |row, origin| row.child(origin))
                            .when(can_load_earlier, |row| {
                                row.child(self.conversation_history_loader(tab_id, cx))
                            }),
                    )
                    .into_any_element();
            }
            return self.conversation_empty_state(cx);
        }
        let anchored = self.conversation_anchor_active(tab_id, cx);
        let anchor_row = anchored
            .then(|| {
                rows.iter()
                    .rposition(|row| matches!(&row.kind, RichConversationRowKind::User(_)))
                    .map(|row| turn_top_row(&rows, row))
            })
            .flatten();
        let anchored = anchored && anchor_row.is_some();
        let state = self.active_conversation_list_state(tab_id, rows.len(), anchored);
        let view = self.conversation_list_view(
            tab_id,
            state,
            ConversationListContent(rows),
            ConversationListPresentation {
                active_find_row,
                selection: None,
                can_load_earlier,
                anchored,
                anchor_row,
            },
            cx,
        );
        AnyView::from(view)
            .cached(
                gpui::StyleRefinement::default()
                    .flex_1()
                    .min_h_0()
                    .size_full(),
            )
            .into_any_element()
    }

    pub(super) fn tab_shows_conversation(&self, tab: &Tab, cx: &App) -> bool {
        shows_conversation(
            &tab.kind,
            self.pending_optimistic_entry(tab.id, &[], cx).is_some(),
        )
    }

    pub(super) fn pending_optimistic_entry(
        &self,
        tab_id: TabId,
        entries: &[backend_protocol::DisplayEntry],
        cx: &App,
    ) -> Option<backend_protocol::DisplayEntry> {
        let pending = self
            .sessions
            .read(cx)
            .local()
            .pending_prompts
            .get(&tab_id)?;
        let restoration = pending.restoration.as_ref()?;
        let run_id = match pending.phase {
            PendingPromptPhase::Running { run_id }
            | PendingPromptPhase::Stopping {
                run_id: Some(run_id),
            } => run_id,
            PendingPromptPhase::Creating
            | PendingPromptPhase::CancellingCreate
            | PendingPromptPhase::Stopping { run_id: None } => {
                backend_protocol::RunId::from_uuid(Uuid::nil())
            }
        };
        // Tool/thinking/assistant rows can beat the task-session prompt into
        // the stream. Keep the optimistic user row until that run has an
        // actual user message; suppressing it on any entry causes the prompt
        // to disappear during precisely that stream-first window.
        if run_id.into_uuid() != Uuid::nil() && run_has_user_message(entries, run_id) {
            return None;
        }
        Some(optimistic_conversation_entry(
            tab_id,
            run_id,
            &restoration.optimistic,
            self.utc_now(),
        ))
    }

    fn rich_conversation_rows(
        &self,
        entries: &[backend_protocol::DisplayEntry],
        allow_fork: bool,
        timeline: Option<&automations::AutomationTimelineRows>,
        cx: &App,
    ) -> Vec<RichConversationRow> {
        let groups = backend_protocol::group_conversation_entries(entries);
        with_turn_times(match timeline {
            Some(timeline) => self.timeline_rows(groups, timeline, |group, hide_request| {
                self.rich_group_rows(group, allow_fork, hide_request, cx)
            }),
            None => groups
                .into_iter()
                .flat_map(|group| self.rich_group_rows(group, allow_fork, false, cx))
                .collect(),
        })
    }

    /// The rows of one turn. `hide_request` leaves out a request that
    /// repeats the one an automation's earlier run already showed.
    fn rich_group_rows(
        &self,
        group: backend_protocol::ConversationGroup,
        allow_fork: bool,
        hide_request: bool,
        cx: &App,
    ) -> Vec<RichConversationRow> {
        let locale = self.locale();
        let group_key = group.key.clone();
        let turn_timestamp = group
            .user_entry
            .as_ref()
            .and_then(|entry| entry.normalized())
            .and_then(|entry| entry.timestamp.clone());
        let last_assistant_key = group.following_entries.iter().rev().find_map(|entry| {
            entry.normalized().and_then(|normalized| {
                matches!(
                    normalized.entry_type,
                    backend_protocol::NormalizedEntryType::AssistantMessage
                )
                .then(|| entry.key.clone())
            })
        });
        let mut group_rows = Vec::new();

        if let Some(user) = group.user_entry.filter(|_| !hide_request) {
            let search_text = display_entry_search_text(&user, locale);
            group_rows.push(RichConversationRow {
                group_key: group_key.clone(),
                kind: RichConversationRowKind::User(Arc::new(user)),
                search_text,
                spacing_after: if self.is_edge() { 12.0 } else { 0.0 },
            });
        }

        for segment in backend_protocol::segment_conversation_entries(&group.following_entries) {
            match segment {
                backend_protocol::ConversationSegment::Entry(entry) => {
                    let entry = *entry;
                    let search_text = display_entry_search_text(&entry, locale);
                    let assistant_content = entry.normalized().and_then(|normalized| {
                        matches!(
                            normalized.entry_type,
                            backend_protocol::NormalizedEntryType::AssistantMessage
                        )
                        .then(|| normalized.content.clone())
                    });
                    if let Some(content) = assistant_content {
                        let markdown_key = format!("{}:{}", entry.run_id, entry.key);
                        let entry = Arc::new(entry);
                        let markdown =
                            self.conversation_markdown_document(Some(&markdown_key), &content, cx);
                        let block_count = markdown.blocks.len().max(1);
                        let actions_owner =
                            last_assistant_key.as_deref() == Some(entry.key.as_str());
                        for block_index in 0..block_count {
                            group_rows.push(RichConversationRow {
                                group_key: group_key.clone(),
                                kind: RichConversationRowKind::AssistantBlock {
                                    entry: entry.clone(),
                                    markdown: markdown.clone(),
                                    block_index: (!markdown.blocks.is_empty())
                                        .then_some(block_index),
                                    actions_owner,
                                    show_actions: actions_owner && block_index + 1 == block_count,
                                    allow_fork,
                                    turn_timestamp: turn_timestamp.clone(),
                                },
                                search_text: markdown
                                    .blocks
                                    .get(block_index)
                                    .map(|block| find::block_visible_text(&markdown, block))
                                    .unwrap_or_default(),
                                spacing_after: if block_index + 1 == block_count {
                                    ACTIVITY_BLOCK_GAP
                                } else {
                                    12.0
                                },
                            });
                        }
                    } else {
                        let show_actions =
                            last_assistant_key.as_deref() == Some(entry.key.as_str());
                        group_rows.push(RichConversationRow {
                            group_key: group_key.clone(),
                            kind: RichConversationRowKind::Entry {
                                entry: Arc::new(entry),
                                show_actions,
                                allow_fork,
                                turn_timestamp: turn_timestamp.clone(),
                            },
                            search_text,
                            spacing_after: ACTIVITY_BLOCK_GAP,
                        });
                    }
                }
                backend_protocol::ConversationSegment::ThinkingSteps {
                    key,
                    entries,
                    live,
                    awaiting_approval,
                    label,
                    ..
                } => {
                    let search_text = entries
                        .iter()
                        .map(|entry| display_entry_search_text(entry, locale))
                        .collect::<Vec<_>>()
                        .join("\n");
                    group_rows.push(RichConversationRow {
                        group_key: group_key.clone(),
                        kind: RichConversationRowKind::ThinkingSteps {
                            key,
                            entries,
                            live,
                            awaiting_approval,
                            label,
                        },
                        search_text,
                        spacing_after: ACTIVITY_BLOCK_GAP,
                    });
                }
            }
        }
        group_rows
    }

    fn cached_rich_conversation_rows(
        &self,
        tab_id: TabId,
        entries: &Arc<Vec<backend_protocol::DisplayEntry>>,
        allow_fork: bool,
        cx: &App,
    ) -> Arc<Vec<RichConversationRow>> {
        let start = self.conversation_window_start(tab_id, entries);
        let timeline = self.conversation_timeline(tab_id);
        let fingerprint = timeline.as_ref().map(|timeline| timeline.fingerprint);
        if let Some(projection) = self
            .conversation_views
            .row_projections
            .borrow_mut()
            .get_mut(&tab_id)
            .filter(|projection| projection.matches(entries, start, allow_fork, fingerprint))
        {
            // An equivalent dirty feed can have a new allocation. Promote
            // that identity after the one value comparison so subsequent
            // frames take the constant-time identity check again.
            projection.entries = entries.clone();
            return projection.rows.clone();
        }

        let builds = &self.conversation_views.row_projection_builds;
        builds.set(builds.get() + 1);
        let rows = Arc::new(self.rich_conversation_rows(
            &entries[start..],
            allow_fork,
            timeline.as_ref(),
            cx,
        ));
        self.conversation_views.row_projections.borrow_mut().insert(
            tab_id,
            ConversationRowProjection::new(
                entries.clone(),
                start,
                allow_fork,
                fingerprint,
                rows.clone(),
            ),
        );
        rows
    }

    fn assistant_fork_anchor(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        allow_fork: bool,
        cx: &App,
    ) -> Option<(
        TaskId,
        backend_protocol::RunId,
        Option<backend_protocol::ForkWorkspace>,
    )> {
        allow_fork.then(|| {
            self.task_id_for_tab(tab_id).map(|task_id| {
                let is_general = self
                    .sessions
                    .read(cx)
                    .backend_task(task_id)
                    .and_then(|task| {
                        self.sessions
                            .read(cx)
                            .backend_projects()
                            .iter()
                            .find(|project| project.id == task.project_id)
                    })
                    .is_some_and(|project| project.is_general);
                let workspace = (!is_general).then_some(backend_protocol::ForkWorkspace::Same);
                (task_id, display.run_id, workspace)
            })
        })?
    }

    fn rich_assistant_markdown_block(
        &self,
        tab_id: TabId,
        row: &RichConversationRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let RichConversationRowKind::AssistantBlock {
            entry,
            markdown,
            block_index,
            actions_owner,
            show_actions,
            allow_fork,
            turn_timestamp,
        } = &row.kind
        else {
            return div().into_any_element();
        };
        let block_index = *block_index;
        let actions_owner = *actions_owner;
        let Some(normalized) = entry.normalized() else {
            return self.rich_entry(
                tab_id,
                entry,
                ConversationEntryRenderContext {
                    show_actions: *show_actions,
                    allow_fork: *allow_fork,
                    turn_timestamp: turn_timestamp.as_deref(),
                },
                cx,
            );
        };
        let markdown_identity = format!("{}-{}", entry.run_id, entry.key);
        let body = block_index
            .and_then(|block_index| {
                self.conversation_markdown_block(
                    tab_id,
                    &markdown_identity,
                    markdown,
                    block_index,
                    cx,
                )
            })
            .unwrap_or_else(|| div().w_full().into_any_element());
        let hover_key = entry.key.clone();
        let hover_shell = cx.weak_entity();
        let fork_anchor = self.assistant_fork_anchor(tab_id, entry, *allow_fork, cx);
        let first_block = block_index.is_none_or(|index| index == 0);
        let last_block = block_index.is_none_or(|index| index + 1 == markdown.blocks.len());
        div()
            .id(SharedString::from(format!(
                "assistant-message-hover-{}-{}",
                entry.key,
                block_index.map_or_else(|| "empty".into(), |index| index.to_string())
            )))
            .w_full()
            .relative()
            .min_w_0()
            .flex()
            .flex_col()
            .px(px(if self.is_edge() {
                0.0
            } else {
                CONVERSATION_MESSAGE_PADDING_X
            }))
            .when(first_block && !self.is_edge(), |row| row.pt(px(4.0)))
            .when(last_block && !self.is_edge(), |row| row.pb(px(4.0)))
            .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
            .line_height(px(self.conversation_body_line_height()))
            .on_hover(move |hovered, _window, cx| {
                if actions_owner {
                    let _ = hover_shell.update(cx, |shell, cx| {
                        shell.set_message_action_hover(hover_key.clone(), *hovered, cx);
                    });
                }
            })
            .child(body)
            .when(last_block, |row| {
                row.children(self.mentioned_svg_previews(tab_id, &markdown.content, cx))
            })
            .when(*show_actions, |row| {
                row.child(
                    div()
                        .when(self.is_edge(), |actions| {
                            actions.absolute().right_0().top(relative(1.0))
                        })
                        .when(!self.is_edge(), |actions| {
                            actions.mt(px(MESSAGE_ACTIONS_GAP))
                        })
                        .child(
                            self.message_actions(
                                &entry.key,
                                &normalized.content,
                                normalized
                                    .timestamp
                                    .as_deref()
                                    .or(turn_timestamp.as_deref()),
                                !self.is_edge(),
                                fork_anchor,
                                cx,
                            ),
                        ),
                )
            })
            .into_any_element()
    }

    fn rich_conversation_row(
        &self,
        tab_id: TabId,
        row_index: usize,
        row: &RichConversationRow,
        presentation: ConversationRowPresentation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ConversationRowPresentation {
            latest_plan,
            settled_work,
            active_find,
            can_load_earlier,
            header_frame,
        } = presentation;
        let first_row = row_index == 0;
        let group_name = SharedString::from(format!("conversation-turn-{}", row.group_key));
        let registry = self.conversation_views.selection_registry(tab_id);
        let _selection_scope = self.message_selection_scope(matches!(
            row.kind,
            RichConversationRowKind::User(_) | RichConversationRowKind::AssistantBlock { .. }
        ));
        registry.borrow_mut().begin_row(row_index);
        let content = match &row.kind {
            RichConversationRowKind::User(entry) => {
                let message = self.rich_user_message(tab_id, entry, cx);
                sticky::UserHeader {
                    element: div()
                        .w_full()
                        .bg(self.transcript_surface())
                        .child(message)
                        .children(SelectionRegistry::take_row_probe(&registry))
                        .into_any_element(),
                    row: row_index,
                    frame: header_frame.clone(),
                }
                .into_any_element()
            }
            RichConversationRowKind::Entry {
                entry,
                show_actions,
                allow_fork,
                turn_timestamp,
            } => self.rich_entry(
                tab_id,
                entry,
                ConversationEntryRenderContext {
                    show_actions: *show_actions,
                    allow_fork: *allow_fork,
                    turn_timestamp: turn_timestamp.as_deref(),
                },
                cx,
            ),
            RichConversationRowKind::AssistantBlock { .. } => {
                self.rich_assistant_markdown_block(tab_id, row, cx)
            }
            RichConversationRowKind::ThinkingSteps {
                key,
                entries,
                live,
                awaiting_approval,
                label,
            } => self.rich_thinking_steps(
                tab_id,
                key,
                entries,
                ThinkingSegmentPresentation {
                    latest_plan,
                    live: *live,
                    awaiting_approval: *awaiting_approval,
                    label: label.as_deref(),
                    settled: settled_work,
                },
                cx,
            ),
            RichConversationRowKind::AutomationRun(row) => {
                self.automation_timeline_row(tab_id, row, cx)
            }
            RichConversationRowKind::TurnTime(timestamp) => self.turn_time_line(timestamp),
        };
        let centered_row = div()
            .w_full()
            .max_w(px(CONTENT_MAX_WIDTH))
            .mx_auto()
            .pb(px(row.spacing_after))
            .flex()
            .flex_col()
            .rounded(px(6.0))
            .group(group_name)
            .when(active_find, |row| row.bg(p::primary_alpha(0.055)))
            .when_some(
                first_row
                    .then(|| self.conversation_fork_origin(tab_id, cx))
                    .flatten(),
                |row, origin| row.child(origin),
            )
            .when(first_row && can_load_earlier, |row| {
                row.child(self.conversation_history_loader(tab_id, cx))
            })
            .child(content)
            .children(SelectionRegistry::end_row(&registry));
        sticky::MeasuredRow {
            element: div().w_full().child(centered_row).into_any_element(),
            row: row_index,
            frame: header_frame,
        }
        .into_any_element()
    }

    pub(super) fn rich_conversation_group(
        &self,
        tab_id: TabId,
        group: &backend_protocol::ConversationGroup,
        allow_fork: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group_name = SharedString::from(format!("conversation-turn-{}", group.key));
        let mut body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(ACTIVITY_BLOCK_GAP))
            .group(group_name.clone());
        if let Some(user) = group.user_entry.as_ref() {
            body = body.child(self.rich_user_message(tab_id, user, cx));
        }
        let turn_timestamp = group
            .user_entry
            .as_ref()
            .and_then(|entry| entry.normalized())
            .and_then(|entry| entry.timestamp.as_deref());

        let segments = backend_protocol::segment_conversation_entries(&group.following_entries);
        let last_assistant_key = group.following_entries.iter().rev().find_map(|entry| {
            entry.normalized().and_then(|normalized| {
                matches!(
                    normalized.entry_type,
                    backend_protocol::NormalizedEntryType::AssistantMessage
                )
                .then(|| entry.key.clone())
            })
        });
        let latest = group
            .following_entries
            .iter()
            .rev()
            .find(|e| plan::todos(e).is_some());
        for segment in &segments {
            body = body.child(match segment {
                backend_protocol::ConversationSegment::Entry(entry) => self.rich_entry(
                    tab_id,
                    entry,
                    ConversationEntryRenderContext {
                        show_actions: last_assistant_key.as_deref() == Some(entry.key.as_str()),
                        allow_fork,
                        turn_timestamp,
                    },
                    cx,
                ),
                backend_protocol::ConversationSegment::ThinkingSteps {
                    key,
                    entries,
                    live,
                    awaiting_approval,
                    label,
                    settled,
                } => self.rich_thinking_steps(
                    tab_id,
                    key,
                    entries,
                    ThinkingSegmentPresentation {
                        latest_plan: latest
                            .and_then(|last| entries.iter().position(|e| e.key == last.key)),
                        live: *live,
                        awaiting_approval: *awaiting_approval,
                        label: label.as_deref(),
                        settled: *settled,
                    },
                    cx,
                ),
            });
        }
        body.into_any_element()
    }

    pub(super) fn rich_user_message(
        &self,
        tab_id: TabId,
        entry: &backend_protocol::DisplayEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.request_bubble(tab_id, entry, RequestSurface::Transcript, cx)
    }

    /// Space above a request bubble inside its row; the pinned copy reuses it.
    pub(super) fn request_row_padding(&self) -> f32 {
        if self.is_edge() {
            12.0
        } else {
            20.0
        }
    }

    pub(super) fn pinned_user_message(
        &self,
        tab_id: TabId,
        entry: &backend_protocol::DisplayEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.request_bubble(tab_id, entry, RequestSurface::PinnedHeader, cx)
    }

    pub(super) fn preview_user_message(
        &self,
        task_id: TaskId,
        content: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entry = backend_protocol::DisplayEntry {
            key: format!("sidebar-preview-{task_id}-{}", stable_text_hash(content)),
            run_id: backend_protocol::RunId::from_uuid(Uuid::nil()),
            source_index: 0,
            kind: backend_protocol::DisplayEntryKind::Normalized(Box::new(
                backend_protocol::NormalizedEntry {
                    timestamp: None,
                    entry_type: backend_protocol::NormalizedEntryType::UserMessage,
                    content: content.to_string(),
                    metadata: None,
                },
            ))
            .into(),
            wire: serde_json::Value::Null.into(),
        };
        self.request_bubble(
            TabId(Uuid::from_u128(0x70726576696577)),
            &entry,
            RequestSurface::SidebarPreview,
            cx,
        )
    }

    fn request_bubble(
        &self,
        tab_id: TabId,
        entry: &backend_protocol::DisplayEntry,
        surface: RequestSurface,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let collapsed_height = 2.0 * self.conversation_body_line_height();
        let edge_preview = surface == RequestSurface::SidebarPreview && self.is_edge();
        let text = entry
            .normalized()
            .map(|entry| entry.content.clone())
            .unwrap_or_default();
        let timestamp = entry
            .normalized()
            .and_then(|entry| entry.timestamp.as_deref());
        let parsed = parse_context_from_content(&text);
        let expanded = surface.shows_expanded(
            self.conversation_views
                .expanded_long_messages
                .contains(&entry.key),
        );
        let measurements = self.request_measurements(&entry.key);
        let measures_text = !expanded && surface.measures(measurements.text_height.is_some());
        let measures_chips = !expanded
            && surface
                .measures(measurements.chips_width.is_some() && measurements.chips_room.is_some());
        let has_notes = parsed
            .context_entries
            .iter()
            .any(|entry| matches!(entry, ContextEntry::Annotations(_)));
        let foldable =
            surface.has_fold_toggle() && measurements.foldable(collapsed_height, has_notes);
        let copy_text = if parsed.text.trim().is_empty() {
            text.clone()
        } else {
            parsed.text.trim().to_string()
        };
        // Annotation cards are independent of the attachment strip: they fold
        // to chips and expand below it without spending the text's two lines.
        let references = ParsedUserContent {
            context_entries: parsed
                .context_entries
                .iter()
                .filter(|entry| !matches!(entry, ContextEntry::Annotations(_)))
                .cloned()
                .collect(),
            ..parsed.clone()
        };
        let mut pills = self.user_content_pills(tab_id, &entry.key, &references, cx);
        let mut notes = Vec::new();
        for entry in &parsed.context_entries {
            let ContextEntry::Annotations(page) = entry else {
                continue;
            };
            let name = page.path.rsplit('/').next().unwrap_or(&page.path);
            let count = page.notes.len().to_string();
            let heading = self.text_with(
                T::PageAnnotationsHeading,
                &[("count", &count), ("name", name)],
            );
            if expanded {
                notes.push(page_annotations_card(page, heading));
            } else {
                pills.push(
                    div()
                        .h(px(20.0))
                        .max_w(px(260.0))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .px(px(6.0))
                        .rounded(px(4.0))
                        .bg(p::primary_alpha(0.1))
                        .text_size(px(12.0))
                        .text_color(p::blue())
                        .tooltip_text(cx, page.path.clone(), ui_core::MOTION.tooltip_delay)
                        .child(icon("messages-square", 12.0, p::blue()))
                        .child(div().min_w_0().truncate().child(heading))
                        .into_any_element(),
                );
            }
        }
        let has_text = !parsed.text.is_empty();
        let has_pills = !pills.is_empty();
        let mut bubble = div()
            .relative()
            .w_full()
            .px(px(if self.is_edge() {
                11.0
            } else {
                CONVERSATION_CARD_PADDING_X
            }))
            .py(px(8.0))
            .rounded(px(12.0))
            .bg(p::bubble_bg())
            .border_1()
            .border_color(p::card_border())
            .shadow_sm()
            .flex()
            .flex_col()
            .gap(px(6.0));
        if self.is_edge() && !edge_preview {
            // On the sunken edge panel the request is a raised control.
            bubble = bubble
                .py(px(7.0))
                .rounded(px(14.0))
                .bg(crate::edge::style::raised())
                .shadow(Vec::new());
        }
        if edge_preview {
            bubble = bubble
                .px(px(12.0))
                .rounded(px(6.0))
                .border_0()
                .shadow(Vec::new());
        }
        if has_pills {
            let strip = div()
                .relative()
                .flex()
                .gap(px(6.0))
                .when(expanded, |strip| strip.flex_1().flex_wrap())
                .when(!expanded, |strip| strip.flex_none())
                .when(measures_chips, |strip| {
                    strip.child(self.request_measurement(
                        &entry.key,
                        request_fold::RequestMeasure::ChipsWidth,
                        cx,
                    ))
                })
                .children(pills.into_iter().map(|pill| div().flex_none().child(pill)));
            let viewport = div()
                .relative()
                .min_w_0()
                .flex_1()
                .flex()
                .items_start()
                .overflow_hidden()
                .child(strip)
                .when(measures_chips, |viewport| {
                    viewport.child(self.request_measurement(
                        &entry.key,
                        request_fold::RequestMeasure::ChipsRoom,
                        cx,
                    ))
                });
            bubble = bubble.child(div().w_full().flex().items_end().child(viewport).when(
                foldable && !has_text,
                |row| {
                    row.child(self.request_fold_toggle(tab_id, &entry.key, surface, expanded, cx))
                },
            ));
        }
        bubble = bubble.children(notes);
        if has_text {
            let text = div()
                .relative()
                .w_full()
                .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
                .line_height(px(self.conversation_body_line_height()))
                .whitespace_normal()
                .cursor(CursorStyle::IBeam)
                .child(self.selectable_styled_text(tab_id, &parsed.text))
                .when(measures_text, |body| {
                    body.child(self.request_measurement(
                        &entry.key,
                        request_fold::RequestMeasure::TextHeight,
                        cx,
                    ))
                });
            let pin_toggle_top = expanded && surface == RequestSurface::PinnedHeader;
            bubble = bubble.child(
                div()
                    .w_full()
                    .flex()
                    .when(pin_toggle_top, |row| row.items_start())
                    .when(!pin_toggle_top, |row| row.items_end())
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .overflow_hidden()
                            .when(!expanded, |body| body.max_h(px(collapsed_height)))
                            .child(text),
                    )
                    .when(foldable, |row| {
                        row.child(
                            self.request_fold_toggle(tab_id, &entry.key, surface, expanded, cx),
                        )
                    }),
            );
        } else if expanded && !has_pills && foldable {
            // A notes-only request must retain a way to fold the cards again.
            bubble = bubble.child(
                div()
                    .flex()
                    .justify_end()
                    .child(self.request_fold_toggle(tab_id, &entry.key, surface, expanded, cx)),
            );
        }
        if edge_preview {
            return bubble
                .id("edge-preview-request-scroll")
                .css_scroll_surface()
                .max_h(px(240.0))
                .overflow_y_scroll()
                .into_any_element();
        }
        let hover_key = entry.key.clone();
        let hover_shell = cx.weak_entity();
        div()
            .id(SharedString::from(format!(
                "user-message-hover-{}",
                entry.key
            )))
            .w_full()
            .flex()
            .flex_col()
            .items_start()
            .relative()
            .pt(px(self.request_row_padding()))
            .on_hover(move |hovered, _window, cx| {
                let _ = hover_shell.update(cx, |shell, cx| {
                    shell.set_message_action_hover(hover_key.clone(), *hovered, cx);
                });
            })
            .child(bubble)
            .child(
                div()
                    .when(self.is_edge(), |actions| {
                        actions.absolute().right_0().top(relative(1.0))
                    })
                    .when(!self.is_edge(), |actions| {
                        actions.mt(px(MESSAGE_ACTIONS_GAP))
                    })
                    .child(
                        self.message_actions(&entry.key, &copy_text, timestamp, false, None, cx),
                    ),
            )
            .into_any_element()
    }
    pub(super) fn user_content_pills(
        &self,
        tab_id: TabId,
        message_key: &str,
        parsed: &ParsedUserContent,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut pills = Vec::new();
        for (index, entry) in parsed.context_entries.iter().enumerate() {
            let (icon_name, label, tooltip) = match entry {
                ContextEntry::File { path, is_file, .. } => (
                    if *is_file { "file-text" } else { "folder" },
                    path.rsplit('/').next().unwrap_or(path).to_string(),
                    path.clone(),
                ),
                ContextEntry::Session { task_id, .. } => {
                    let fallback = task_id.chars().take(8).collect::<String>();
                    let title = task_id
                        .parse::<TaskId>()
                        .ok()
                        .and_then(|id| self.sessions.read(cx).display_task(id))
                        .map(|task| task.title)
                        .unwrap_or_default();
                    (
                        "messages-square",
                        session_mention_label(&title, &fallback),
                        if title.trim().is_empty() {
                            task_id.clone()
                        } else {
                            title
                        },
                    )
                }
                ContextEntry::Annotations(page) => {
                    let name = page.path.rsplit('/').next().unwrap_or(&page.path);
                    let count = page.notes.len().to_string();
                    let heading = self.text_with(
                        T::PageAnnotationsHeading,
                        &[("count", &count), ("name", name)],
                    );
                    pills.push(page_annotations_card(page, heading));
                    continue;
                }
            };
            let session = match entry {
                ContextEntry::Session { task_id, .. } => task_id.parse::<TaskId>().ok(),
                _ => None,
            };
            let preview =
                session.filter(|task_id| self.sessions.read(cx).display_task(*task_id).is_some());
            let bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
            let paint_bounds = bounds.clone();
            pills.push(
                div()
                    .id(SharedString::from(format!(
                        "user-context-{message_key}-{index}"
                    )))
                    .relative()
                    .when_some(preview, |pill, task_id| {
                        pill.child(
                            canvas(
                                move |bounds, _, _| paint_bounds.set(Some(bounds)),
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                        .on_hover(cx.listener(
                            move |shell, hovered, _, cx| {
                                if let Some(bounds) = bounds.get() {
                                    shell.session_preview_hover(
                                        task_id,
                                        SessionPreviewAnchor::Text {
                                            left: f32::from(bounds.left()),
                                            top: f32::from(bounds.top()),
                                            bottom: f32::from(bounds.bottom()),
                                        },
                                        *hovered,
                                        cx,
                                    );
                                }
                            },
                        ))
                    })
                    .when_some(session, |pill, task_id| {
                        pill.cursor_pointer().on_click(cx.listener(
                            move |shell, event: &ClickEvent, _, cx| {
                                if event.standard_click() {
                                    cx.stop_propagation();
                                    shell.open_mentioned_session(task_id, cx);
                                }
                            },
                        ))
                    })
                    .h(px(20.0))
                    .max_w(px(260.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .bg(p::primary_alpha(0.1))
                    .text_size(px(12.0))
                    .text_color(p::blue())
                    .when(preview.is_none(), |pill| {
                        pill.tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
                    })
                    .child(icon(icon_name, 12.0, p::blue()))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .child(self.selectable_styled_text(tab_id, &label)),
                    )
                    .into_any_element(),
            );
        }
        for (index, skill) in parsed.skill_entries.iter().enumerate() {
            let tooltip = skill.id.clone();
            pills.push(
                div()
                    .id(SharedString::from(format!(
                        "user-skill-{message_key}-{index}"
                    )))
                    .h(px(20.0))
                    .max_w(px(260.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(6.0))
                    .rounded(px(4.0))
                    .bg(p::success_alpha(0.1))
                    .text_size(px(12.0))
                    .text_color(p::added())
                    .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
                    .child(icon("sparkles", 12.0, p::added()))
                    .child(
                        div().min_w_0().truncate().child(
                            self.selectable_styled_text(tab_id, &format!("#{}", skill.name)),
                        ),
                    )
                    .into_any_element(),
            );
        }
        for (index, image_entry) in parsed.image_entries.iter().enumerate() {
            let display_name = if image_entry.name.is_empty() {
                image_entry
                    .path
                    .rsplit('/')
                    .next()
                    .filter(|name| !name.is_empty())
                    .unwrap_or("image")
                    .to_string()
            } else {
                image_entry.name.clone()
            };
            let tooltip = image_entry.path.clone();
            let preview_url = attached_image_path(&image_entry.path)
                .and_then(|path| self.documents.read(cx).images().get(&path))
                .and_then(|state| match state {
                    ImageMetadataState::Ready(metadata) if metadata.exists => {
                        metadata.proxy_url.clone()
                    }
                    ImageMetadataState::Loading
                    | ImageMetadataState::Ready(_)
                    | ImageMetadataState::Failed(_) => None,
                });
            let preview_key = format!("user-image-{message_key}-{index}");
            let preview_visible = preview_url.is_some()
                && self.conversation_views.image_preview.visible() == Some(preview_key.as_str());
            let hover_key = preview_key.clone();
            let has_preview = preview_url.is_some();
            pills.push(
                div()
                    .relative()
                    .child(
                        div()
                            .id(SharedString::from(preview_key))
                            .when(has_preview, |pill| {
                                pill.on_hover(cx.listener(move |shell, hovered: &bool, _, cx| {
                                    shell.hover_image_preview(hover_key.clone(), *hovered, cx);
                                }))
                            })
                            .h(px(20.0))
                            .max_w(px(260.0))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .px(px(6.0))
                            .rounded(px(4.0))
                            .bg(p::primary_alpha(0.1))
                            .text_size(px(12.0))
                            .text_color(p::blue())
                            .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
                            .child(icon("image", 12.0, p::blue()))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(self.selectable_styled_text(tab_id, &display_name)),
                            ),
                    )
                    // Deferred so the preview escapes the sticky message and the
                    // scroll container that would otherwise clip it.
                    .when_some(
                        preview_url.filter(|_| preview_visible),
                        |pill, preview_url| {
                            pill.child(
                                div().absolute().left_0().top(px(24.0)).child(deferred(
                                    anchored().snap_to_window_with_margin(px(8.0)).child(
                                        div()
                                            .p(px(4.0))
                                            .rounded(px(8.0))
                                            .border_1()
                                            .border_color(p::card_border())
                                            .bg(p::card_bg())
                                            .shadow_sm()
                                            .child(
                                                conversation_image(preview_url)
                                                    .max_w(px(320.0))
                                                    .max_h(px(288.0))
                                                    .rounded(px(4.0))
                                                    .object_fit(ObjectFit::Contain),
                                            ),
                                    ),
                                )),
                            )
                        },
                    )
                    .into_any_element(),
            );
        }
        pills
    }

    pub(super) fn mark_message_copied(&mut self, key: String, cx: &mut Context<Self>) {
        self.conversation_views.copied_message_generation = self
            .conversation_views
            .copied_message_generation
            .wrapping_add(1);
        let generation = self.conversation_views.copied_message_generation;
        self.conversation_views
            .copied_messages
            .insert(key.clone(), generation);
        cx.notify();
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1_500))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.conversation_views.copied_messages.get(&key) == Some(&generation) {
                    shell.conversation_views.copied_messages.remove(&key);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn hover_image_preview(&mut self, key: String, hovered: bool, cx: &mut Context<Self>) {
        if !hovered {
            if self.conversation_views.image_preview.leave(&key) {
                cx.notify();
            }
            return;
        }
        let generation = self.conversation_views.image_preview.arm(key);
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(IMAGE_PREVIEW_DELAY).await;
            let _ = shell.update(cx, |shell, cx| {
                if shell.conversation_views.image_preview.open(generation) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn set_message_action_hover(
        &mut self,
        key: String,
        visible: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = if visible {
            self.conversation_views
                .hovered_message_actions
                .insert(key.clone())
        } else {
            self.conversation_views.hovered_message_actions.remove(&key)
        };
        if !changed {
            return;
        }

        self.conversation_views.message_action_transition_generation = self
            .conversation_views
            .message_action_transition_generation
            .wrapping_add(1);
        let generation = self.conversation_views.message_action_transition_generation;
        self.conversation_views.message_action_transitions.insert(
            key.clone(),
            MessageActionTransition {
                visible,
                generation,
            },
        );
        self.notify_transcript_presentation(cx);
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell
                    .conversation_views
                    .message_action_transitions
                    .get(&key)
                    .is_some_and(|transition| transition.generation == generation)
                {
                    shell
                        .conversation_views
                        .message_action_transitions
                        .remove(&key);
                    shell.notify_transcript_presentation(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn set_long_message_expanded(
        &mut self,
        _tab_id: TabId,
        key: String,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        if expanded {
            self.conversation_views
                .expanded_long_messages
                .insert(key.clone());
        } else {
            self.conversation_views.expanded_long_messages.remove(&key);
        }
        cx.notify();
    }

    /// `pinned` keeps the row on screen the way the answer's toolbar stays
    /// visible in the reference; everything else fades in on hover.
    pub(super) fn message_actions(
        &self,
        key: &str,
        text: &str,
        timestamp: Option<&str>,
        pinned: bool,
        fork_anchor: Option<(
            TaskId,
            backend_protocol::RunId,
            Option<backend_protocol::ForkWorkspace>,
        )>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let copy = text.to_string();
        let hovered = self
            .conversation_views
            .hovered_message_actions
            .contains(key);
        // The time is a detail of the message the pointer is on, even on the
        // answer whose icons stay pinned.
        let time = timestamp
            .filter(|_| hovered)
            .and_then(local_message_time)
            .map(|time| message_time_label(&time, &self.local_now(), self.locale()));
        let fork_api = self.api.clone();
        let copied = self.conversation_views.copied_messages.contains_key(key);
        let copy_key = key.to_string();
        let copy_shell = cx.weak_entity();
        let visible = pinned || hovered;
        let transition = (!pinned)
            .then(|| {
                self.conversation_views
                    .message_action_transitions
                    .get(key)
                    .copied()
                    .filter(|transition| transition.visible == visible)
            })
            .flatten();
        let actions = div()
            .h(px(MESSAGE_ACTIONS_ROW_HEIGHT))
            .ml(px(-4.0))
            .flex()
            .items_center()
            .opacity(if visible { 1.0 } else { 0.0 })
            .child(
                div()
                    .id(SharedString::from(format!("copy-message-{key}")))
                    .size(px(MESSAGE_ACTIONS_ROW_HEIGHT))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .hover(|style| style.bg(p::hover()))
                    .tooltip_text(
                        cx,
                        if copied {
                            self.text(T::Copied)
                        } else {
                            self.text(T::CopyMessage)
                        },
                        200,
                    )
                    .on_click(move |event: &ClickEvent, _window, cx| {
                        if !event.standard_click() {
                            return;
                        }
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                        let copy_key = copy_key.clone();
                        let _ = copy_shell.update(cx, |shell, cx| {
                            shell.mark_message_copied(copy_key, cx);
                        });
                    })
                    .child(icon(
                        if copied { "check" } else { "copy" },
                        MESSAGE_ACTIONS_ICON_SIZE,
                        p::muted(),
                    )),
            )
            .when_some(fork_anchor, move |actions, (task_id, run_id, workspace)| {
                actions.child(
                    div()
                        .id(SharedString::from(format!("fork-message-{key}")))
                        .size(px(MESSAGE_ACTIONS_ROW_HEIGHT))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(5.0))
                        .cursor_pointer()
                        .hover(|style| style.bg(p::hover()))
                        .tooltip_text(cx, self.text(T::ContinueFromHere), 200)
                        .on_click(move |event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                fork_api.request_run_fork(task_id, run_id, workspace);
                            }
                        })
                        .child(icon("git-branch", MESSAGE_ACTIONS_ICON_SIZE, p::muted())),
                )
            })
            .when_some(time, |actions, time| {
                actions.child(
                    div()
                        .ml(px(8.0))
                        .text_size(px(MESSAGE_ACTIONS_TIME_FONT_SIZE))
                        .text_color(p::quiet_text())
                        .child(time),
                )
            });
        if let Some(transition) = transition {
            actions
                .with_animation(
                    SharedString::from(format!(
                        "message-actions-fade-{key}-{}",
                        transition.generation
                    )),
                    Animation::new(Duration::from_millis(150)).with_easing(ui_standard_ease),
                    move |actions, progress| {
                        actions.opacity(message_action_transition_opacity(
                            transition.visible,
                            progress,
                        ))
                    },
                )
                .into_any_element()
        } else {
            actions.into_any_element()
        }
    }

    /// The centered time above a request that starts a new stretch of the
    /// conversation.
    fn turn_time_line(&self, timestamp: &str) -> AnyElement {
        let label = local_message_time(timestamp)
            .map(|time| turn_time_label(&time, &self.local_now(), self.locale()))
            .unwrap_or_default();
        div()
            .w_full()
            .pt(px(if self.is_edge() { 12.0 } else { 24.0 }))
            .flex()
            .justify_center()
            .text_size(px(TURN_TIME_FONT_SIZE))
            .line_height(px(TURN_TIME_LINE_HEIGHT))
            .text_color(p::quiet_text())
            .child(label)
            .into_any_element()
    }

    pub(super) fn rich_entry(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        render_context: ConversationEntryRenderContext<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _selection_scope =
            self.message_selection_scope(display.normalized().is_some_and(|entry| {
                matches!(
                    entry.entry_type,
                    backend_protocol::NormalizedEntryType::UserMessage
                        | backend_protocol::NormalizedEntryType::AssistantMessage
                )
            }));
        match display.kind.as_ref() {
            backend_protocol::DisplayEntryKind::Stdout(content) => {
                self.raw_log_entry(Some(tab_id), content, false)
            }
            backend_protocol::DisplayEntryKind::Stderr(content) => {
                self.raw_log_entry(Some(tab_id), content, true)
            }
            backend_protocol::DisplayEntryKind::Diagnostic { label, detail } => div()
                .w_full()
                .rounded(px(7.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::hover())
                .px(px(10.0))
                .py(px(8.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(p::deleted())
                        .child(label.clone()),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(p::muted())
                        .child(detail.clone()),
                )
                .into_any_element(),
            backend_protocol::DisplayEntryKind::Normalized(entry) => {
                self.rich_normalized_entry(tab_id, display, entry, render_context, cx)
            }
        }
    }

    pub(super) fn rich_normalized_entry(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        entry: &backend_protocol::NormalizedEntry,
        render_context: ConversationEntryRenderContext<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use backend_protocol::NormalizedEntryType;
        match &entry.entry_type {
            NormalizedEntryType::UserMessage => self.rich_user_message(tab_id, display, cx),
            NormalizedEntryType::AssistantMessage => {
                let fork_anchor = render_context
                    .allow_fork
                    .then(|| {
                        self.task_id_for_tab(tab_id).map(|task_id| {
                            let is_general = self
                                .sessions
                                .read(cx)
                                .backend_task(task_id)
                                .and_then(|task| {
                                    self.sessions
                                        .read(cx)
                                        .backend_projects()
                                        .iter()
                                        .find(|project| project.id == task.project_id)
                                })
                                .is_some_and(|project| project.is_general);
                            let workspace =
                                (!is_general).then_some(backend_protocol::ForkWorkspace::Same);
                            (task_id, display.run_id, workspace)
                        })
                    })
                    .flatten();
                let hover_key = display.key.clone();
                let hover_shell = cx.weak_entity();
                div()
                    .id(SharedString::from(format!(
                        "assistant-message-hover-{}",
                        display.key
                    )))
                    .w_full()
                    .flex()
                    .flex_col()
                    .px(px(if self.is_edge() {
                        0.0
                    } else {
                        CONVERSATION_MESSAGE_PADDING_X
                    }))
                    .on_hover(move |hovered, _window, cx| {
                        if render_context.show_actions {
                            let _ = hover_shell.update(cx, |shell, cx| {
                                shell.set_message_action_hover(hover_key.clone(), *hovered, cx);
                            });
                        }
                    })
                    .child(self.markdown_body(tab_id, &entry.content, cx))
                    .children(self.mentioned_svg_previews(tab_id, &entry.content, cx))
                    .when(render_context.show_actions, |row| {
                        row.child(self.message_actions(
                            &display.key,
                            &entry.content,
                            entry.timestamp.as_deref().or(render_context.turn_timestamp),
                            true,
                            fork_anchor,
                            cx,
                        ))
                    })
                    .into_any_element()
            }
            NormalizedEntryType::SystemMessage => {
                if is_compact_system_annotation(&entry.content) {
                    self.compact_system_annotation(&entry.content)
                } else if let Some((model, effort)) = run_with_model_info(&entry.content) {
                    let mut text = self.text(T::TranscriptRunWith).replace("{model}", model);
                    if let Some(effort) = effort {
                        text.push_str(" · ");
                        text.push_str(
                            &self
                                .text(T::TranscriptReasoningEffort)
                                .replace("{effort}", effort),
                        );
                    }
                    div()
                        .px(px(16.0))
                        .py(px(6.0))
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child(self.selectable_styled_text(tab_id, &text))
                        .into_any_element()
                } else {
                    self.collapsible_annotation(
                        &display.key,
                        &entry.content,
                        false,
                        None,
                        tab_id,
                        cx,
                    )
                }
            }
            NormalizedEntryType::ErrorMessage { error_type } => {
                // The server writes a remote host's lease failure in English.
                let localized = crate::remote_hosts::localized_error(self.locale(), &entry.content);
                self.collapsible_annotation(
                    &display.key,
                    localized.as_deref().unwrap_or(&entry.content),
                    true,
                    Some(error_type),
                    tab_id,
                    cx,
                )
            }
            NormalizedEntryType::UserFeedback { .. } => {
                self.collapsible_annotation(&display.key, &entry.content, false, None, tab_id, cx)
            }
            NormalizedEntryType::NextAction {
                failed,
                execution_processes,
                needs_setup,
            } => div()
                .text_size(px(11.5))
                .text_color(if *failed { p::deleted() } else { p::muted() })
                .child(if entry.content.trim().is_empty() {
                    format!(
                        "{} process{}{}",
                        execution_processes,
                        if *execution_processes == 1 { "" } else { "es" },
                        if *needs_setup {
                            " · setup required"
                        } else {
                            ""
                        }
                    )
                } else {
                    entry.content.clone()
                })
                .into_any_element(),
            // Outside a work section the turn's state is unknown here: a step
            // shows the status it was given.
            NormalizedEntryType::ToolUse { .. } | NormalizedEntryType::Thinking => {
                self.rich_working_entry(tab_id, display, true, cx)
            }
            NormalizedEntryType::Loading => {
                self.shimmer_label(&display.key, &entry.content, Duration::from_millis(2_000))
            }
            NormalizedEntryType::Unknown => self.diagnostic_raw_log_entry(
                "unknown normalized entry",
                &display.wire.to_string(),
                true,
            ),
        }
    }

    /// Explicit absolute images load directly. Inferred images always need
    /// a positive probe, even when the author wrote an absolute path.
    fn resolved_local_image(
        &self,
        tab_id: TabId,
        src: &str,
        explicit: bool,
        now: Tick,
        cx: &App,
    ) -> ResolvedLocalImage {
        if attached_image_path(src).is_some() || remote_image_source(src).is_some() {
            return ResolvedLocalImage::Missing;
        }
        let raw = if explicit {
            normalize_conversation_file_path_href(src)
        } else {
            src.to_owned()
        };
        let direct = explicit.then(|| absolute_image_target(&raw)).flatten();
        let probe = if let Some(probe) = direct.as_ref() {
            probe
        } else {
            let Some(scope) = self.conversation_path_probe_scope(tab_id, cx) else {
                return ResolvedLocalImage::Missing;
            };
            self.api.request_path_probes(scope, vec![raw.clone()], now);
            match self.sessions.read(cx).path_probes().get(&(scope, raw)) {
                None => return ResolvedLocalImage::Pending,
                Some(Some(probe)) if probe.exists => probe,
                Some(_) => return ResolvedLocalImage::Missing,
            }
        };
        let Some((url, absolute_path)) = local_image_source(probe).zip(probe.absolute_path.clone())
        else {
            return ResolvedLocalImage::Missing;
        };
        ResolvedLocalImage::Found { url, absolute_path }
    }

    pub(super) fn conversation_markdown_image(
        &self,
        tab_id: TabId,
        url: &str,
        alt: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let image = conversation_markdown_image_state(
            url,
            alt,
            self.documents.read(cx).images(),
            self.resolved_local_image(tab_id, url, true, ShellHost::now(cx), cx),
        );
        match image {
            ConversationMarkdownImage::Content {
                url,
                label,
                open_path,
            } => self.conversation_content_image(tab_id, url, label, open_path, cx),
            ConversationMarkdownImage::Loading { label } => image_reference_pill(
                image_pill_slot()
                    .child(crate::icons::spinner(18.0, p::muted()))
                    .into_any_element(),
                label,
                None,
            ),
            ConversationMarkdownImage::Ready { url, label, format } => image_reference_pill(
                conversation_image(url)
                    .size(px(40.0))
                    .flex_none()
                    .rounded(px(4.0))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                label,
                format,
            ),
            ConversationMarkdownImage::Missing { label } => missing_image_pill(label),
        }
    }

    /// An image the agent wrote into its reply, at reading size: its own size
    /// scaled down, ratio kept, to the column width and 480px tall. A local
    /// file opens on click.
    fn conversation_content_image(
        &self,
        tab_id: TabId,
        url: String,
        label: String,
        open_path: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fallback_label = label.clone();
        let loading_label = label.clone();
        let image = conversation_image(url.clone())
            .max_w_full()
            .max_h(px(480.0))
            .rounded(px(6.0))
            .object_fit(ObjectFit::Contain)
            .with_loading(move || {
                image_reference_pill(
                    image_pill_slot()
                        .child(crate::icons::spinner(18.0, p::muted()))
                        .into_any_element(),
                    loading_label.clone(),
                    None,
                )
            })
            .with_fallback(move || missing_image_pill(fallback_label.clone()));
        let Some(open_path) = open_path else {
            return div().py(px(3.0)).child(image).into_any_element();
        };
        let task_run_id = self.selected_run_id_for_tab(tab_id, cx);
        let outlined = self.edge_panel_file_is_open(&open_path, task_run_id, cx);
        let shell = cx.weak_entity();
        div()
            .when(outlined, |view| view.border_1().border_color(p::blue()))
            .id(SharedString::from(format!(
                "conversation-image-{tab_id}-{url}"
            )))
            .py(px(3.0))
            // Reserve the reference pill while the image has no intrinsic size.
            .min_h(px(56.0))
            .max_w_full()
            .cursor(CursorStyle::PointingHand)
            .tooltip_text(cx, label, ui_core::MOTION.tooltip_delay)
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let _ = shell.update(cx, |shell, cx| {
                    shell.open_conversation_file_path(open_path.clone(), task_run_id, cx);
                });
            })
            .child(image)
            .into_any_element()
    }

    /// Where this tab's conversation resolves path references from.
    ///
    /// The task, not its run: every run of a task shares one worktree, so a
    /// follow-up must not re-resolve references the conversation already
    /// rendered. A task that has not run yet resolves against its project
    /// checkout server-side, so no run is needed here either; a tab with no
    /// task at all has nothing to resolve against.
    fn conversation_path_probe_scope(
        &self,
        tab_id: TabId,
        cx: &App,
    ) -> Option<backend_protocol::PathProbeScope> {
        if let Some(scope) = self.conversation_views.markdown_path_scope.get() {
            return Some(scope);
        }
        let tab = self.surface_tab(tab_id)?;
        let TabKind::Session { task_id, .. } = tab.kind else {
            return None;
        };
        let task_id = task_id?;
        self.sessions
            .read(cx)
            .display_task(task_id)
            .map(|_| backend_protocol::PathProbeScope::Task(task_id))
    }

    pub(in crate::shell) fn activate_conversation_link(
        &mut self,
        tab_id: TabId,
        action: ConversationLinkAction,
        task_run_id: Option<backend_protocol::RunId>,
        opener: crate::external_navigation::LinkOpener,
        cx: &mut Context<Self>,
    ) {
        match action {
            ConversationLinkAction::External(url) => {
                if self.is_edge() {
                    // The edge window has no tabs to hold a page.
                    if let Err(error) = crate::external_navigation::open(cx, &url) {
                        self.session_cards.side_panel.notice = Some(error.to_string());
                    }
                } else if opener == crate::external_navigation::LinkOpener::InApp
                    && ui_core::external_url::ExternalUrl::parse(&url).is_ok_and(|url| url.is_web())
                {
                    self.open_browser_tab(url, cx);
                } else {
                    self.open_external_url(&url, cx);
                }
            }
            ConversationLinkAction::Anchor { target, owner_row } => {
                self.navigate_conversation_anchor(tab_id, &target, owner_row, cx)
            }
            ConversationLinkAction::File(path) => {
                self.open_conversation_file_path(path, task_run_id, cx);
            }
            ConversationLinkAction::Session { task_id, .. } => {
                self.open_mentioned_session(task_id, cx);
            }
        }
    }

    fn navigate_conversation_anchor(
        &mut self,
        tab_id: TabId,
        target: &str,
        owner_row: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let rows = self.rich_conversation_rows(
            &self.projected_conversation_entries(tab_id, cx),
            true,
            self.conversation_timeline(tab_id).as_ref(),
            cx,
        );
        let owner = owner_row
            .and_then(|row| rows.get(row))
            .and_then(|row| match &row.kind {
                RichConversationRowKind::AssistantBlock { entry, .. } => Some(entry.key.as_str()),
                _ => None,
            });
        let destination = rows.iter().enumerate().find_map(|(index, row)| {
            let RichConversationRowKind::AssistantBlock {
                entry,
                markdown,
                block_index: Some(block),
                ..
            } = &row.kind
            else {
                return None;
            };
            if owner.is_some_and(|owner| owner != entry.key) {
                return None;
            }
            let block = markdown.blocks.get(*block)?;
            let matches = if let Some(id) = target.strip_prefix("#note:") {
                matches!(block, ConversationMarkdownBlock::Footnote { anchor, .. } if anchor == id)
            } else if let Some(id) = target.strip_prefix("#ref:") {
                let source = match block {
                    ConversationMarkdownBlock::Paragraph(source)
                    | ConversationMarkdownBlock::Heading { source, .. } => source.clone(),
                    ConversationMarkdownBlock::List(indices)
                    | ConversationMarkdownBlock::Quote(indices)
                    | ConversationMarkdownBlock::Table(indices) => indices
                        .iter()
                        .filter_map(|index| markdown.document.lines.get(*index))
                        .filter_map(|line| markdown.content.get(line.line_range.clone()))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                };
                source.contains(&format!("#note:{id}"))
            } else {
                false
            };
            matches.then_some(index)
        });
        if let Some(row) = destination {
            self.position_conversation_row(tab_id, row, true, cx);
        }
    }

    fn resolved_conversation_links(
        &self,
        tab_id: TabId,
        links: Vec<ConversationLink>,
        now: Tick,
        cx: &App,
    ) -> Vec<ConversationLink> {
        // Edge clicks resolve against the card's run in edge_open_file. Keep
        // missing/unreadable targets clickable too, so that route can show its
        // notice and hand the file to the default app instead of dropping it.
        if self.is_edge() {
            return links;
        }
        let Some(scope) = self.conversation_path_probe_scope(tab_id, cx) else {
            return links
                .into_iter()
                .filter(|link| !matches!(link.action, ConversationLinkAction::File(_)))
                .collect();
        };
        let candidates = links
            .iter()
            .filter_map(|link| match &link.action {
                ConversationLinkAction::File(path) => Some(path.clone()),
                ConversationLinkAction::External(_)
                | ConversationLinkAction::Anchor { .. }
                | ConversationLinkAction::Session { .. } => None,
            })
            .collect();
        self.api.request_path_probes(scope, candidates, now);
        links
            .into_iter()
            .filter_map(|mut link| match &link.action {
                ConversationLinkAction::External(_)
                | ConversationLinkAction::Anchor { .. }
                | ConversationLinkAction::Session { .. } => Some(link),
                ConversationLinkAction::File(raw) => {
                    let probe = self
                        .sessions
                        .read(cx)
                        .path_probes()
                        .get(&(scope, raw.clone()))
                        .and_then(Option::as_ref)?;
                    let mut target = probe.absolute_path.clone()?;
                    if let Some(line) = probe.line {
                        target.push(':');
                        target.push_str(&line.to_string());
                        if let Some(column) = probe.column {
                            target.push(':');
                            target.push_str(&column.to_string());
                        }
                    }
                    link.action = ConversationLinkAction::File(target);
                    Some(link)
                }
            })
            .collect()
    }

    pub(super) fn conversation_inline_text_element(
        &self,
        tab_id: TabId,
        identity: &str,
        inline: ConversationInlineText,
        full_width: bool,
        text_size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut inline =
            resolve_session_mentions(inline, |slug| self.session_mention_target(slug, cx));
        let owner_row = self
            .conversation_views
            .selection_registry(tab_id)
            .borrow()
            .current_row();
        for link in &mut inline.links {
            if let ConversationLinkAction::Anchor {
                owner_row: owner, ..
            } = &mut link.action
            {
                *owner = owner_row;
            }
        }
        inline.links =
            self.resolved_conversation_links(tab_id, inline.links, ShellHost::now(cx), cx);
        for run in &mut inline.runs {
            let linked = inline
                .links
                .iter()
                .any(|link| ranges_overlap(&link.hit_range, &run.range));
            run.style = match (run.style, linked) {
                (ConversationInlineStyle::CodeLink, false) => ConversationInlineStyle::Code,
                (ConversationInlineStyle::Code, true) => ConversationInlineStyle::CodeLink,
                (ConversationInlineStyle::Link, false) => ConversationInlineStyle::Body,
                (style, _) => style,
            };
        }
        let element_id = SharedString::from(format!("conversation-inline-{tab_id}-{identity}"));
        let hovered_link = self
            .conversation_views
            .hovered_link
            .borrow()
            .as_ref()
            .filter(|(id, _)| *id == element_id)
            .map(|(_, range)| range.clone());
        let code_ranges = inline
            .runs
            .iter()
            .filter(|run| {
                matches!(
                    run.style,
                    ConversationInlineStyle::Code | ConversationInlineStyle::CodeLink
                )
            })
            .map(|run| run.range.clone())
            .collect::<Vec<_>>();
        let styled = StyledText::new(SharedString::from(inline.text.clone()))
            .with_inline_metrics(inline_code_metrics(&code_ranges, text_size))
            .with_font_family_overrides(
                code_ranges
                    .iter()
                    .map(|range| (range.clone(), SharedString::from(p::MONO_FONT))),
            );
        let layout = styled.layout().clone();
        let code_pills =
            inline_code_pills(layout.clone(), inline.text.clone(), code_ranges, text_size);
        let layout_for_mentions = layout.clone();
        let open_ranges = inline
            .links
            .iter()
            .filter_map(|link| match &link.action {
                ConversationLinkAction::File(path)
                    if self.is_edge()
                        && self.edge_panel_file_is_open(
                            path,
                            self.selected_run_id_for_tab(tab_id, cx),
                            cx,
                        ) =>
                {
                    Some(link.hit_range.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        let open_layout = layout.clone();
        let outline_text = inline.text.clone();
        let open_outline = (!open_ranges.is_empty()).then(|| {
            canvas(
                |_, _, _| {},
                move |_, _, window, cx| {
                    for range in &open_ranges {
                        let glyphs = range_glyph_bounds(&open_layout, &outline_text, range.clone());
                        for bounds in link_outline_runs(glyphs) {
                            gpui::Refineable::refined(
                                gpui::Style::default(),
                                p::focus_ring_style(gpui::StyleRefinement::default()),
                            )
                            .paint(
                                Bounds::from_corners(
                                    point(bounds.left() - px(2.0), bounds.top()),
                                    point(bounds.right() + px(2.0), bounds.bottom()),
                                ),
                                window,
                                cx,
                                |_, _| {},
                            );
                        }
                    }
                },
            )
            .absolute()
            .inset_0()
        });
        let selected =
            self.claim_selectable_text(tab_id, &inline.text, SegmentJoin::NewLine, layout.clone());
        let style_runs = inline
            .runs
            .iter()
            .filter_map(|run| {
                let style = match run.style {
                    ConversationInlineStyle::Body => return None,
                    ConversationInlineStyle::Bold => HighlightStyle {
                        font_weight: Some(gpui::FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                    ConversationInlineStyle::Emphasis => HighlightStyle {
                        color: Some(p::muted().into()),
                        font_style: (run.style == ConversationInlineStyle::Emphasis)
                            .then_some(FontStyle::Normal),
                        ..Default::default()
                    },
                    // The pill behind a code span is painted separately; the
                    // run keeps the body color and the regular weight.
                    ConversationInlineStyle::Code => HighlightStyle {
                        color: Some(p::text().into()),
                        font_weight: Some(gpui::FontWeight::NORMAL),
                        ..Default::default()
                    },
                    ConversationInlineStyle::CodeLink => HighlightStyle {
                        color: Some(p::blue().into()),
                        font_weight: Some(gpui::FontWeight::NORMAL),
                        ..Default::default()
                    },
                    ConversationInlineStyle::Strike => HighlightStyle {
                        strikethrough: Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: None,
                        }),
                        ..Default::default()
                    },
                    ConversationInlineStyle::Link => HighlightStyle {
                        color: Some(p::blue().into()),
                        font_weight: Some(gpui::FontWeight::MEDIUM),
                        ..Default::default()
                    },
                };
                let hovered = hovered_link
                    .as_ref()
                    .is_some_and(|link| ranges_overlap(link, &run.range));
                let style = if hovered {
                    HighlightStyle {
                        underline: Some(gpui::UnderlineStyle {
                            thickness: px(1.0),
                            color: None,
                            wavy: false,
                        }),
                        ..style
                    }
                } else {
                    style
                };
                Some((run.range.clone(), style))
            })
            .collect::<Vec<_>>();
        let highlights = self.text_highlights_with_find(tab_id, &inline.text, style_runs, selected);
        let styled = if highlights.is_empty() {
            styled
        } else {
            styled.with_highlights(highlights)
        };
        let task_run_id = self.selected_run_id_for_tab(tab_id, cx);
        let shell = cx.weak_entity();
        let links = Rc::new(inline.links);
        let mentions = self.conversation_session_mentions(&element_id, &links, cx);
        let text: AnyElement = if links.is_empty() {
            styled.into_any_element()
        } else {
            let hover_links = links.clone();
            let hover_layout = layout.clone();
            let hover_shell = shell.clone();
            let hovered = self.conversation_views.hovered_link.clone();
            let hover_id = element_id.clone();
            gpui::InteractiveText::new(SharedString::from(format!("{element_id}-text")), styled)
                .on_hover(move |byte, _event, window, cx| {
                    let link = byte.and_then(|byte| {
                        hover_links
                            .iter()
                            .find(|link| range_contains_click(&link.hit_range, byte))
                    });
                    let previous = {
                        let mut hovered = hovered.borrow_mut();
                        let previous = hovered
                            .as_ref()
                            .filter(|(id, _)| *id == hover_id)
                            .map(|(_, range)| range.clone());
                        match link {
                            Some(link) => {
                                *hovered = Some((hover_id.clone(), link.hit_range.clone()));
                            }
                            None if previous.is_some() => *hovered = None,
                            None => {}
                        }
                        previous
                    };
                    if previous.as_ref() == link.map(|link| &link.hit_range) {
                        return;
                    }
                    window.refresh();
                    let _ = hover_shell.update(cx, |shell, cx| {
                        if let Some(task_id) = mentioned_session_at(&hover_links, previous.as_ref())
                        {
                            shell.mention_preview_leave(task_id, cx);
                        }
                        let Some(link) = link else {
                            return;
                        };
                        let Some(task_id) =
                            mentioned_session_at(&hover_links, Some(&link.hit_range))
                        else {
                            return;
                        };
                        if let Some(anchor) = text_range_anchor(&hover_layout, &link.hit_range) {
                            shell.session_preview_hover(task_id, anchor, true, cx);
                        }
                    });
                })
                .into_any_element()
        };
        div()
            .id(element_id.clone())
            .relative()
            .min_w_0()
            .max_w_full()
            .when(full_width, |line| line.w_full())
            // Each mention is its own tab stop; clicking the text is not a
            // keyboard control of its own.
            .when(!mentions.is_empty(), |line| line.tab_stop(false))
            .cursor(if hovered_link.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            })
            .when(!links.is_empty(), |line| {
                let hovered = self.conversation_views.hovered_link.clone();
                let leave_id = element_id.clone();
                let leave_links = links.clone();
                let leave_shell = shell.clone();
                line.on_hover(move |inside, window, cx| {
                    if *inside {
                        return;
                    }
                    let left = {
                        let mut hovered = hovered.borrow_mut();
                        if hovered.as_ref().is_some_and(|(id, _)| *id == leave_id) {
                            hovered.take().map(|(_, range)| range)
                        } else {
                            None
                        }
                    };
                    let Some(left) = left else {
                        return;
                    };
                    window.refresh();
                    if let Some(task_id) = mentioned_session_at(&leave_links, Some(&left)) {
                        let _ = leave_shell.update(cx, |shell, cx| {
                            shell.mention_preview_leave(task_id, cx);
                        });
                    }
                })
                .on_click(move |event: &ClickEvent, _window, cx| {
                    if !event.standard_click() {
                        return;
                    }
                    let Some(byte) = layout.index_for_position(event.position()).ok() else {
                        return;
                    };
                    let Some(action) = links
                        .iter()
                        .find(|link| range_contains_click(&link.hit_range, byte))
                        .map(|link| link.action.clone())
                    else {
                        return;
                    };
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.conversation_views.has_selection(tab_id) {
                            return;
                        }
                        shell.finish_text_selection(cx);
                        cx.stop_propagation();
                        let opener = crate::external_navigation::LinkOpener::for_click(event, cx);
                        shell.activate_conversation_link(tab_id, action, task_run_id, opener, cx);
                    });
                })
            })
            .children(code_pills)
            .child(text)
            .children(session_mention_overlay(&mentions, layout_for_mentions))
            .children(open_outline)
            .children(mentions.iter().map(|mention| {
                let task_id = mention.task_id;
                div()
                    .id(SharedString::from(format!(
                        "{element_id}-mention-{}",
                        mention.range.start
                    )))
                    .absolute()
                    .size_0()
                    .track_focus(&mention.focus)
                    .tab_index(0)
                    .on_key_down(cx.surface_listener(
                        move |shell, event: &KeyDownEvent, window, cx| {
                            let key = event.keystroke.key.to_lowercase();
                            if matches!(key.as_str(), "enter" | "return" | "space") {
                                window.prevent_default();
                                cx.stop_propagation();
                                shell.open_mentioned_session(task_id, cx);
                            }
                        },
                    ))
            }))
            .into_any_element()
    }

    /// The session a slug names, in the form a mention renders.
    fn session_mention_target(&self, slug: &str, cx: &App) -> Option<SessionMentionTarget> {
        let task_id = self.sessions.read(cx).session_by_slug(slug)?;
        let task = self.sessions.read(cx).display_task(task_id)?;
        let has_logo = agent_logo(task.last_executor.as_deref(), 0.0, p::muted());
        Some(SessionMentionTarget {
            task_id,
            title: task.title,
            agent: task.last_executor.filter(|_| has_logo.is_some()),
        })
    }

    /// The mentions among `links`, each with the focus handle that makes it a
    /// tab stop. Handles are keyed by where the mention sits, so a re-render
    /// keeps its focus.
    fn conversation_session_mentions(
        &self,
        element_id: &SharedString,
        links: &[ConversationLink],
        cx: &mut Context<Self>,
    ) -> Rc<Vec<ConversationSessionMention>> {
        let mut focus = self.conversation_views.session_mention_focus.borrow_mut();
        // Bounded like the other per-frame caches: a handle dropped here only
        // costs the focus of a mention that long scrolled away.
        if focus.len() >= 1024 {
            focus.clear();
        }
        Rc::new(
            links
                .iter()
                .filter_map(|link| {
                    let ConversationLinkAction::Session { task_id, agent } = &link.action else {
                        return None;
                    };
                    Some(ConversationSessionMention {
                        range: link.hit_range.clone(),
                        task_id: *task_id,
                        agent: agent.clone(),
                        focus: focus
                            .entry(format!("{element_id}-{}", link.hit_range.start))
                            .or_insert_with(|| cx.focus_handle().tab_stop(true))
                            .clone(),
                    })
                })
                .collect(),
        )
    }

    pub(super) fn conversation_markdown_inline(
        &self,
        tab_id: TabId,
        identity: &str,
        source: &str,
        uppercase: bool,
        text_size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut pieces = conversation_inline_pieces(source);
        if uppercase {
            for piece in &mut pieces {
                let ConversationInlinePiece::Text(inline) = piece else {
                    continue;
                };
                let uppercase_text = inline.text.to_uppercase();
                if uppercase_text.len() == inline.text.len() {
                    inline.text = uppercase_text;
                } else {
                    // Unicode uppercasing can change byte lengths. Keep the
                    // transformed visual text without stale hit/style ranges.
                    inline.text = uppercase_text;
                    inline.runs.clear();
                    inline.links.clear();
                    inline.slug_candidates.clear();
                }
            }
        }
        if pieces.len() == 1 {
            return match pieces.pop().unwrap() {
                ConversationInlinePiece::Text(inline) => self.conversation_inline_text_element(
                    tab_id, identity, inline, true, text_size, cx,
                ),
                ConversationInlinePiece::Image { alt, url } => {
                    self.conversation_markdown_image(tab_id, &url, &alt, cx)
                }
            };
        }
        let children = pieces
            .into_iter()
            .enumerate()
            .map(|(index, piece)| match piece {
                ConversationInlinePiece::Text(inline) => self.conversation_inline_text_element(
                    tab_id,
                    &format!("{identity}-{index}"),
                    inline,
                    false,
                    text_size,
                    cx,
                ),
                ConversationInlinePiece::Image { alt, url } => {
                    self.conversation_markdown_image(tab_id, &url, &alt, cx)
                }
            })
            .collect::<Vec<_>>();
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .children(children)
            .into_any_element()
    }

    pub(super) fn conversation_markdown_line(
        &self,
        tab_id: TabId,
        content: &str,
        document: &parser::VaultDocument,
        line_index: usize,
        identity: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let line = document.lines.get(line_index)?;
        let mut theme = conversation_markdown_theme();
        theme.font_size = self.conversation_size(theme.font_size);
        theme.line_height = self.conversation_size(theme.line_height);
        let links = self.resolved_conversation_links(
            tab_id,
            conversation_links(document, content),
            ShellHost::now(cx),
            cx,
        );
        let task_run_id = self.selected_run_id_for_tab(tab_id, cx);
        if let Some(spec) = parser::parse_image(&content[line.line_range.clone()]) {
            return Some(self.conversation_markdown_image(tab_id, &spec.url, &spec.alt, cx));
        }
        let render_line = |selection: Option<Range<usize>>| {
            render_gpui::render_editor_line(
                &document.lines,
                line_index,
                content,
                0,
                selection,
                false,
                false,
                &theme,
                &[],
                &[],
                None,
                None,
                None,
                None,
                None,
                None,
                true,
                false,
                false,
                None,
                false,
                None,
                None,
            )
        };
        // The line's text chunks only exist after rendering, so a selected line
        // renders once to learn its chunk ranges and once more with the
        // selection painted from those ranges.
        let (_, mut element, mut hits) = render_line(None)?;
        if let Some(selection) = self.markdown_line_selection(tab_id, content, &hits) {
            (_, element, hits) = render_line(Some(selection))?;
        }
        for hit in &hits {
            self.claim_selectable_text(
                tab_id,
                &content[hit.byte_range.clone()],
                SegmentJoin::NewLine,
                hit.layout.clone(),
            );
        }
        let line_links = links
            .iter()
            .filter(|link| ranges_overlap(&link.hit_range, &line.line_range))
            .cloned()
            .collect::<Vec<_>>();
        if line_links.is_empty() {
            // `render_editor_line` is intrinsically sized. Inside a
            // conversation flex column that otherwise collapses a plain line
            // to its min-content width, so every row gets a full-width context.
            return Some(
                div()
                    .w_full()
                    .min_w_0()
                    .cursor(CursorStyle::IBeam)
                    .child(element)
                    .into_any_element(),
            );
        }
        let shell = cx.weak_entity();
        Some(
            div()
                .id(SharedString::from(format!(
                    "conversation-markdown-link-{tab_id}-{identity}-{line_index}"
                )))
                .w_full()
                .on_click(move |event: &ClickEvent, _window, cx| {
                    if !event.standard_click() {
                        return;
                    }
                    let position = event.position();
                    let clicked_byte = hits.iter().find_map(|hit| {
                        hit.layout
                            .index_for_position(position)
                            .ok()
                            .map(|index| hit.source_byte_for_layout_index(index))
                    });
                    let Some(action) = clicked_byte.and_then(|byte| {
                        line_links
                            .iter()
                            .find(|link| range_contains_click(&link.hit_range, byte))
                            .map(|link| link.action.clone())
                    }) else {
                        return;
                    };
                    let _ = shell.update(cx, |shell, cx| {
                        if shell.conversation_views.has_selection(tab_id) {
                            return;
                        }
                        shell.finish_text_selection(cx);
                        cx.stop_propagation();
                        let opener = crate::external_navigation::LinkOpener::for_click(event, cx);
                        shell.activate_conversation_link(tab_id, action, task_run_id, opener, cx);
                    });
                })
                .child(element)
                .into_any_element(),
        )
    }

    /// One bullet or numbered item. The item's prose runs through the same
    /// inline pipeline as a paragraph, so it shapes at the transcript's type
    /// size; the editor's line renderer paints source lines at the editor's own
    /// (one step larger) scale. The marker is drawn here because the inline
    /// pipeline drops marker spans.
    pub(super) fn conversation_markdown_heading(
        &self,
        tab_id: TabId,
        identity: &str,
        level: u8,
        source: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (font_size, line_height, top_padding, subtle) = match level {
            1 => (20.0, 28.0, 12.0, false),
            2 => (18.5, 26.0, 8.0, false),
            3 => (17.0, 24.0, 4.0, false),
            4 => (16.0, 24.0, 4.0, true),
            5 => (14.0, 23.0, 0.0, true),
            _ => (14.0, 23.0, 0.0, true),
        };
        let (font_size, line_height, top_padding) = (
            self.conversation_size(font_size),
            self.conversation_size(line_height),
            self.conversation_size(top_padding),
        );
        div()
            .w_full()
            .min_w_0()
            .pt(px(top_padding))
            .text_size(px(font_size))
            .line_height(px(line_height))
            .font_weight(if subtle {
                gpui::FontWeight::SEMIBOLD
            } else {
                gpui::FontWeight::BOLD
            })
            .text_color(if subtle { p::muted() } else { p::text() })
            .child(self.conversation_markdown_inline(
                tab_id,
                identity,
                source,
                level >= 6,
                font_size,
                cx,
            ))
            .into_any_element()
    }

    pub(super) fn conversation_markdown_raw_code(
        &self,
        tab_id: TabId,
        identity: &str,
        body: &str,
    ) -> AnyElement {
        let code_lines = if body.is_empty() {
            vec![div()
                .min_h(px(self.conversation_size(CONVERSATION_CODE_LINE_HEIGHT)))
                .into_any_element()]
        } else {
            body.split('\n')
                .map(|line| {
                    let line = preserve_code_line_whitespace(line);
                    div()
                        .w_full()
                        .min_w_0()
                        .cursor(CursorStyle::IBeam)
                        .child(self.selectable_styled_text(tab_id, &line))
                        .into_any_element()
                })
                .collect::<Vec<_>>()
        };
        div()
            .id(SharedString::from(format!(
                "conversation-markdown-code-{identity}"
            )))
            .w_full()
            .min_w_0()
            .max_w_full()
            .horizontal_scroll()
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::hover())
            .px(px(14.0))
            .py(px(12.0))
            .text_size(px(self.conversation_size(CONVERSATION_CODE_FONT_SIZE)))
            .line_height(px(self.conversation_size(CONVERSATION_CODE_LINE_HEIGHT)))
            .font_family(p::MONO_FONT)
            .children(code_lines)
            .into_any_element()
    }

    fn conversation_diagram(
        &self,
        tab_id: TabId,
        identity: &str,
        kind: DiagramKind,
        body: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cache_key = (body.to_string(), kind);
        let (rendered, loading) = if let Some(rendered) = self
            .conversation_views
            .diagram_render_cache
            .borrow()
            .get(&cache_key)
            .cloned()
        {
            (rendered, false)
        } else {
            let schedule = self.conversation_views.diagram_active_renders.get() < 2
                && self
                    .conversation_views
                    .diagram_render_pending
                    .borrow_mut()
                    .insert(cache_key.clone());
            if schedule {
                self.conversation_views
                    .diagram_active_renders
                    .set(self.conversation_views.diagram_active_renders.get() + 1);
                let pending_key = cache_key.clone();
                let render_body = body.to_string();
                let render_task = cx
                    .background_executor()
                    .spawn(async move { kind.render(&render_body) });
                cx.spawn(async move |shell, cx| {
                    let result = render_task.await;
                    let _ = shell.update(cx, |shell, cx| {
                        shell
                            .conversation_views
                            .diagram_render_pending
                            .borrow_mut()
                            .remove(&pending_key);
                        shell.conversation_views.diagram_active_renders.set(
                            shell
                                .conversation_views
                                .diagram_active_renders
                                .get()
                                .saturating_sub(1),
                        );
                        let mut cache = shell.conversation_views.diagram_render_cache.borrow_mut();
                        // Conversation history can be long lived; keep successful and
                        // failed parses hot without allowing arbitrary transcript input
                        // to grow an unbounded process cache.
                        if cache.len() >= 256 {
                            cache.clear();
                        }
                        cache.insert(pending_key, result);
                        cx.notify();
                    });
                })
                .detach();
            }
            (Err("Rendering diagram…".into()), true)
        };
        if kind == DiagramKind::Svg && !loading && rendered.is_err() {
            return self.conversation_markdown_raw_code(tab_id, identity, body);
        }
        let raw_selected = self
            .conversation_views
            .diagram_raw_blocks
            .contains(identity);
        let show_raw = raw_selected || (!loading && rendered.is_err());
        let render_key = identity.to_string();
        let render_shell = cx.weak_entity();
        let raw_key = identity.to_string();
        let raw_shell = cx.weak_entity();
        let expand = rendered.as_ref().ok().cloned().map(|diagram| {
            if kind == DiagramKind::Svg {
                return svg_preview::Expand { diagram }.into_any_element();
            }
            let expand_key = identity.to_string();
            let expand_shell = cx.weak_entity();
            div()
                .id(SharedString::from(format!("expand-mermaid-{identity}")))
                .size(px(22.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .cursor_pointer()
                .hover(|style| style.text_color(p::text()))
                .on_click(move |event: &ClickEvent, _window, cx| {
                    if !event.standard_click() {
                        return;
                    }
                    cx.stop_propagation();
                    let _ = expand_shell.update(cx, |shell, cx| {
                        shell.conversation_views.expanded_mermaid = Some(ExpandedMermaidState {
                            identity: expand_key.clone(),
                            diagram: diagram.clone(),
                            scale: 1.0,
                            scroll: ScrollHandle::new(),
                        });
                        cx.notify();
                    });
                })
                .child(icon("maximize-2", 13.0, p::muted()))
                .into_any_element()
        });
        let body_element = if loading && !raw_selected {
            div()
                .h(px(132.0))
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .child(crate::icons::spinner(16.0, p::muted()))
                .into_any_element()
        } else if show_raw {
            self.conversation_markdown_raw_code(tab_id, &format!("{identity}-raw"), body)
        } else {
            let diagram = rendered.as_ref().expect("successful diagram render");
            let image = svg_preview::image(diagram);
            div()
                .id(SharedString::from(format!("mermaid-preview-{identity}")))
                .w_full()
                .max_w_full()
                .horizontal_scroll()
                .p(px(12.0))
                .child(
                    image
                        .flex_none()
                        .w(px(diagram.width.max(260.0)))
                        .h(px(diagram.height.max(132.0)))
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element()
        };
        let error = if loading { None } else { rendered.err() };
        div()
            .id(SharedString::from(format!(
                "conversation-mermaid-{identity}"
            )))
            .w_full()
            .min_w_0()
            .max_w_full()
            .rounded(px(4.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::primary_alpha(0.015))
            .overflow_hidden()
            .child(
                div()
                    .h(px(34.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px(px(8.0))
                    .border_b_1()
                    .border_color(p::card_border())
                    .bg(p::hover())
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p::muted())
                            .child(if kind == DiagramKind::Svg {
                                "SVG"
                            } else {
                                "MERMAID"
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .when(!show_raw, |controls| {
                                controls
                                    .when_some(expand, |controls, expand| controls.child(expand))
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .p(px(2.0))
                                    .rounded(px(4.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .bg(p::card_bg())
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "mermaid-rendered-{identity}"
                                            )))
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(3.0))
                                            .text_size(px(11.0))
                                            .text_color(if raw_selected {
                                                p::muted()
                                            } else {
                                                p::text()
                                            })
                                            .when(!raw_selected, |button| button.bg(p::pressed()))
                                            .cursor_pointer()
                                            .on_click(move |event: &ClickEvent, _window, cx| {
                                                if !event.standard_click() {
                                                    return;
                                                }
                                                cx.stop_propagation();
                                                let _ = render_shell.update(cx, |shell, cx| {
                                                    shell
                                                        .conversation_views
                                                        .diagram_raw_blocks
                                                        .remove(&render_key);
                                                    cx.notify();
                                                });
                                            })
                                            .child(self.text(if kind == DiagramKind::Svg {
                                                T::FilePreviewTitle
                                            } else {
                                                T::MermaidRenderedLabel
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "mermaid-raw-{identity}"
                                            )))
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(3.0))
                                            .text_size(px(11.0))
                                            .text_color(if raw_selected {
                                                p::text()
                                            } else {
                                                p::muted()
                                            })
                                            .when(raw_selected, |button| button.bg(p::pressed()))
                                            .cursor_pointer()
                                            .on_click(move |event: &ClickEvent, _window, cx| {
                                                if !event.standard_click() {
                                                    return;
                                                }
                                                cx.stop_propagation();
                                                let _ = raw_shell.update(cx, |shell, cx| {
                                                    shell
                                                        .conversation_views
                                                        .diagram_raw_blocks
                                                        .insert(raw_key.clone());
                                                    cx.notify();
                                                });
                                            })
                                            .child(self.text(T::RawLabel)),
                                    ),
                            ),
                    ),
            )
            .child(body_element)
            .when_some(error, |card, error| {
                card.child(
                    div()
                        .px(px(12.0))
                        .py(px(8.0))
                        .border_t_1()
                        .border_color(p::card_border())
                        .text_size(px(11.0))
                        .text_color(p::deleted())
                        .child(format!("Couldn’t render diagram · {error}")),
                )
            })
            .into_any_element()
    }

    pub(super) fn conversation_markdown_code(
        &self,
        tab_id: TabId,
        identity: &str,
        language: &str,
        body: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if language.eq_ignore_ascii_case("mermaid") {
            let color = p::text();
            let dark = (color.r + color.g + color.b) / 3.0 > 0.65;
            self.conversation_diagram(tab_id, identity, DiagramKind::Mermaid { dark }, body, cx)
        } else if language.eq_ignore_ascii_case("svg") && svg_preview::complete(body) {
            self.conversation_diagram(tab_id, identity, DiagramKind::Svg, body, cx)
        } else {
            self.conversation_markdown_raw_code(tab_id, identity, body)
        }
    }

    fn conversation_markdown_document(
        &self,
        message_key: Option<&str>,
        content: &str,
        cx: &App,
    ) -> Arc<ConversationMarkdownDocument> {
        let content = normalize_conversation_chapter_headings(content);
        let content = gfm::prepare_source(&resolve_markdown_image_urls(
            &content,
            self.documents.read(cx).images(),
        ));
        if let Some(message_key) = message_key {
            if let Some(cached) = self
                .conversation_views
                .message_markdown_cache
                .borrow()
                .get(message_key)
                .filter(|cached| cached.content.as_ref() == content)
                .cloned()
            {
                return cached;
            }
        }
        let content_hash = stable_text_hash(&content);
        if message_key.is_none() {
            if let Some(cached) = self
                .conversation_views
                .markdown_cache
                .borrow()
                .get(&content_hash)
                .filter(|cached| cached.content.as_ref() == content)
                .cloned()
            {
                return cached;
            }
        }

        let document = parser::parse_vault_document(&content);
        let blocks = Arc::from(conversation_markdown_blocks(&content, &document.lines));
        let cached = Arc::new(ConversationMarkdownDocument {
            content_hash,
            content: Arc::from(content),
            document,
            blocks,
        });
        if let Some(message_key) = message_key {
            let message_key = message_key.to_string();
            let is_new = self
                .conversation_views
                .message_markdown_cache
                .borrow_mut()
                .insert(message_key.clone(), cached.clone())
                .is_none();
            if is_new {
                let mut order = self
                    .conversation_views
                    .message_markdown_cache_order
                    .borrow_mut();
                order.push_back(message_key);
                while order.len() > 512 {
                    if let Some(evicted) = order.pop_front() {
                        self.conversation_views
                            .message_markdown_cache
                            .borrow_mut()
                            .remove(&evicted);
                    }
                }
            }
            return cached;
        }
        let mut cache = self.conversation_views.markdown_cache.borrow_mut();
        // Non-message Markdown is uncommon and immutable. Message revisions
        // use the bounded identity cache above, so a stream cannot flush every
        // completed document from this shared cache.
        if cache.len() >= 256 {
            cache.clear();
        }
        cache.insert(content_hash, cached.clone());
        cached
    }

    fn conversation_markdown_block(
        &self,
        tab_id: TabId,
        identity_prefix: &str,
        markdown: &ConversationMarkdownDocument,
        block_index: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let block = markdown.blocks.get(block_index)?;
        let content = markdown.content.as_ref();
        let document = &markdown.document;
        let identity = format!("{identity_prefix}-{block_index}");
        match block {
            ConversationMarkdownBlock::Paragraph(source) => {
                Some(self.conversation_markdown_inline(
                    tab_id,
                    &identity,
                    source,
                    false,
                    self.conversation_size(CONVERSATION_BODY_FONT_SIZE),
                    cx,
                ))
            }
            ConversationMarkdownBlock::Footnote { number, source, .. } => Some(
                div()
                    .w_full()
                    .border_t_1()
                    .border_color(p::card_border())
                    .pt(px(8.0))
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .child(self.selectable_styled_text(tab_id, &format!("[{number}]")))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(self.markdown_body(tab_id, source, cx)),
                    )
                    .into_any_element(),
            ),
            ConversationMarkdownBlock::Heading { level, source } => {
                Some(self.conversation_markdown_heading(tab_id, &identity, *level, source, cx))
            }
            ConversationMarkdownBlock::Code { language, body } => {
                Some(self.conversation_markdown_code(tab_id, &identity, language, body, cx))
            }
            ConversationMarkdownBlock::HorizontalRule => Some(
                div()
                    .w_full()
                    .py(px(12.0))
                    .child(div().w_full().h(px(1.0)).bg(p::card_border()))
                    .into_any_element(),
            ),
            ConversationMarkdownBlock::Image(line_index) => self.conversation_markdown_line(
                tab_id,
                content,
                document,
                *line_index,
                &identity,
                cx,
            ),
            ConversationMarkdownBlock::Quote(line_indices) => {
                let source = conversation_quote_source(content, &document.lines, line_indices);
                Some(
                    div()
                        .w_full()
                        .min_w_0()
                        .pl(px(17.0))
                        .border_l(px(3.0))
                        .border_color(p::card_border())
                        .text_color(p::muted())
                        .child(self.markdown_body(tab_id, &source, cx))
                        .into_any_element(),
                )
            }
            ConversationMarkdownBlock::List(line_indices) => {
                let source = line_indices
                    .iter()
                    .filter_map(|index| document.lines.get(*index))
                    .filter_map(|line| content.get(line.line_range.clone()))
                    .collect::<Vec<_>>()
                    .join("\n");
                let children = gfm::list_items(&source)
                    .into_iter()
                    .enumerate()
                    .map(|(index, (marker, body))| {
                        div()
                            .id(SharedString::from(format!("list-item-{identity}-{index}")))
                            .flex()
                            .items_start()
                            .gap(px(CONVERSATION_LIST_MARKER_GAP))
                            .child(
                                div()
                                    .h(px(self.conversation_body_line_height()))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .child(if marker == "☑" || marker == "☐" {
                                        conversation_task_checkbox(marker == "☑")
                                    } else if marker == "•" {
                                        div()
                                            .size(px(CONVERSATION_LIST_BULLET_SIZE))
                                            .rounded_full()
                                            .bg(p::muted())
                                            .into_any_element()
                                    } else {
                                        self.selectable_styled_text(tab_id, &marker)
                                            .into_any_element()
                                    }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(self.markdown_body(tab_id, &body, cx)),
                            )
                            .into_any_element()
                    })
                    .collect::<Vec<_>>();
                Some(
                    div()
                        .id(SharedString::from(format!(
                            "conversation-markdown-group-{identity}"
                        )))
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        // Markers hang inside the list, not on the prose margin.
                        .pl(px(CONVERSATION_LIST_INDENT))
                        .gap(px(8.0))
                        .children(children)
                        .into_any_element(),
                )
            }
            ConversationMarkdownBlock::Table(line_indices) => self.conversation_markdown_table(
                tab_id,
                content,
                document,
                line_indices,
                &identity,
                cx,
            ),
        }
    }

    /// A pipe table, drawn as a grid on the Markdown column.
    ///
    /// Every cell holds prose, so it renders through the same inline pipeline a
    /// paragraph does: a code span stays a run inside the cell's own line box,
    /// instead of becoming a box of its own that the rest of the cell has to
    /// wrap around. Columns are fitted once for the whole block, so each row
    /// lines up without measuring.
    pub(super) fn conversation_markdown_table(
        &self,
        tab_id: TabId,
        content: &str,
        document: &parser::VaultDocument,
        line_indices: &[usize],
        identity: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let rows = conversation_table_rows(content, &document.lines, line_indices);
        // Columns are fitted at 100% and drawn at the conversation scale, so
        // a zoomed table wraps where the unzoomed one would at that width.
        let scale = self.conversation_views.scale.get();
        let widths = conversation_table_columns(
            &rows,
            self.conversation_views.markdown_width(tab_id) / scale,
        )?
        .into_iter()
        .map(|width| width * scale)
        .collect::<Vec<_>>();
        let aligns = conversation_table_aligns(content, &document.lines, line_indices);
        let registry = self.conversation_views.selection_registry(tab_id);
        let last_row = rows.len().checked_sub(1)?;
        let last_column = widths.len().checked_sub(1)?;
        let children = rows
            .iter()
            .enumerate()
            .map(|(row, cells)| {
                let header = row == 0;
                let bottom = row == last_row;
                let cells = widths.iter().enumerate().map(|(column, width)| {
                    let right = column == last_column;
                    let source = cells.get(column).map(String::as_str).unwrap_or_default();
                    let first = registry.borrow().next_key();
                    let inline = self.conversation_markdown_inline(
                        tab_id,
                        &format!("{identity}-{row}-{column}"),
                        source,
                        false,
                        self.conversation_size(CONVERSATION_BODY_FONT_SIZE),
                        cx,
                    );
                    let probe =
                        first.and_then(|key| registry.borrow_mut().table_cell_probe(key, column));
                    div()
                        .relative()
                        .cursor(CursorStyle::IBeam)
                        .flex_none()
                        .w(px(*width))
                        .min_w_0()
                        .px(px(CONVERSATION_TABLE_CELL_PADDING_X))
                        .py(px(CONVERSATION_TABLE_CELL_PADDING_Y))
                        .border_color(p::card_border())
                        .border_t_1()
                        .border_l_1()
                        .when(right, |cell| cell.border_r_1())
                        .when(bottom, |cell| cell.border_b_1())
                        .line_height(px(
                            self.conversation_size(CONVERSATION_TABLE_CELL_LINE_HEIGHT)
                        ))
                        .flex()
                        // A wrapped cell keeps its neighbours' single line at the
                        // top of the row instead of centering them against it.
                        .items_start()
                        .map(|cell| match aligns.get(column) {
                            Some(ConversationTableAlign::Center) => cell.justify_center(),
                            Some(ConversationTableAlign::End) => cell.justify_end(),
                            _ => cell.justify_start(),
                        })
                        .when(header, |cell| {
                            cell.bg(p::primary_alpha(0.035))
                                .font_weight(gpui::FontWeight::BOLD)
                        })
                        .when(header && column == 0, |cell| {
                            cell.rounded_tl(px(CONVERSATION_TABLE_RADIUS))
                        })
                        .when(header && right, |cell| {
                            cell.rounded_tr(px(CONVERSATION_TABLE_RADIUS))
                        })
                        .when(bottom && column == 0, |cell| {
                            cell.rounded_bl(px(CONVERSATION_TABLE_RADIUS))
                        })
                        .when(bottom && right, |cell| {
                            cell.rounded_br(px(CONVERSATION_TABLE_RADIUS))
                        })
                        .child(inline)
                        .children(probe)
                });
                div().flex().children(cells)
            })
            .collect::<Vec<_>>();
        // The grid is laid out at its own width inside the viewport, so a table
        // whose columns sit at the floor and still overflow has content to
        // scroll to. Rows laid out directly in the scroll container would be
        // stretched to the viewport instead, and the columns past its right
        // edge would be unreachable.
        let grid_width = widths.iter().sum::<f32>();
        Some(
            div()
                .id(SharedString::from(format!(
                    "conversation-markdown-table-{identity}"
                )))
                .w_full()
                .min_w_0()
                .max_w_full()
                .flex()
                .horizontal_scroll()
                .child(
                    div()
                        .flex_none()
                        .w(px(grid_width))
                        .flex()
                        .flex_col()
                        .children(children),
                )
                .into_any_element(),
        )
    }

    /// Render a session reply in a preview with that session's path scope,
    /// independently of the synthetic tab used for text layout and selection.
    pub(super) fn markdown_body_for_task(
        &self,
        tab_id: TabId,
        task_id: TaskId,
        content: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _scope = self
            .conversation_views
            .markdown_path_scope
            .enter(backend_protocol::PathProbeScope::Task(task_id));
        self.markdown_body(tab_id, content, cx)
    }

    /// The transcript's prose leading; edge cards set it tighter.
    pub(super) fn conversation_body_line_height(&self) -> f32 {
        self.conversation_size(if self.is_edge() {
            EDGE_CONVERSATION_BODY_LINE_HEIGHT
        } else {
            CONVERSATION_BODY_LINE_HEIGHT
        })
    }

    pub(super) fn markdown_body(
        &self,
        tab_id: TabId,
        content: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let markdown = self.conversation_markdown_document(None, content, cx);
        let identity = markdown.content_hash.to_string();
        let rendered = (0..markdown.blocks.len())
            .filter_map(|block_index| {
                self.conversation_markdown_block(tab_id, &identity, &markdown, block_index, cx)
            })
            .collect::<Vec<_>>();
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
            .line_height(px(self.conversation_body_line_height()))
            .children(rendered)
            .into_any_element()
    }

    /// A whole Markdown document as its own scrolling surface, outside a
    /// transcript: the file preview reads one this way.
    ///
    /// It is the transcript's renderer, column and typography, so the same
    /// document reads the same whether it arrives in a message or is opened
    /// from disk — and prose that wraps mid-run keeps flowing (a bold lead-in
    /// no longer strands the rest of its sentence on the next line, which the
    /// editor's per-span renderer cannot avoid). Selection comes with it: the
    /// surface paints one row into the tab's registry, and the shell's existing
    /// pointer handling extends and copies it.
    pub(super) fn standalone_markdown_surface(
        &self,
        tab_id: TabId,
        element_id: &'static str,
        content: &str,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _selection_scope = self.message_selection_scope(true);
        let registry = self.conversation_views.selection_registry(tab_id);
        {
            let mut registry = registry.borrow_mut();
            registry.begin_frame();
            registry.begin_row(0);
        }
        let body = self.markdown_body(tab_id, content, cx);
        let selection_probe = SelectionRegistry::end_row(&registry);
        // Tables are fitted in pixels before the surface is laid out, so they
        // use the width the last frame painted at, exactly as a message does.
        let measure_shell = cx.weak_entity();
        let width_probe = canvas(
            move |bounds, _window, cx| {
                let width = conversation_markdown_width(f32::from(bounds.size.width));
                let shell = measure_shell.clone();
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        if (shell.conversation_views.markdown_width(tab_id) - width).abs() > 0.5 {
                            shell.conversation_views.set_markdown_width(tab_id, width);
                            cx.notify();
                        }
                    });
                });
            },
            |_, _, _, _| {},
        )
        .w_full()
        .h_0();
        let selection_shell = cx.weak_entity();
        let dismiss_shell = cx.weak_entity();
        let surface = div()
            .id(SharedString::from(element_id))
            .track_scroll(&scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py(px(18.0))
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, move |event, _window, cx| {
                let _ = selection_shell.update(cx, |shell, cx| {
                    shell.begin_text_selection(tab_id, event, cx);
                });
            })
            .on_mouse_down_out(move |event, _window, cx| {
                if event.button != MouseButton::Left {
                    return;
                }
                let _ = dismiss_shell.update(cx, |shell, cx| {
                    shell.clear_text_selection(tab_id, cx);
                });
            })
            .child(width_probe)
            .child(
                div()
                    .w_full()
                    .max_w(px(CONTENT_MAX_WIDTH))
                    .mx_auto()
                    .px(px(if self.is_edge() {
                        0.0
                    } else {
                        CONVERSATION_MESSAGE_PADDING_X
                    }))
                    .child(body)
                    .children(selection_probe),
            )
            .into_any_element();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(surface)
            .child(super::render::scroll_handle_scrollbar(
                "markdown-file-scrollbar",
                scroll,
            ))
            .into_any_element()
    }

    /// Fold or unfold an automation's quiet runs. The toggle stays where the
    /// reader clicked it rather than the view following the conversation's
    /// end while the rows below it appear or go.
    pub(in crate::shell) fn toggle_folded_runs(
        &mut self,
        tab_id: TabId,
        key: &str,
        cx: &mut Context<Self>,
    ) {
        if !self.automations.unfolded.remove(key) {
            self.automations.unfolded.insert(key.to_owned());
        }
        self.conversation_views.follow_bottom.insert(tab_id, false);
        self.conversation_views.invalidate_row_projections();
        self.recompute_open_conversation_finds(cx);
        cx.notify();
    }

    pub(super) fn set_thinking_segment_expanded(
        &mut self,
        key: String,
        expanded: bool,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = {
            let mut state = self.conversation_views.work_disclosure.borrow_mut();
            if pinned {
                state.set_pinned_open(&key, expanded)
            } else {
                state.set(&key, expanded)
            }
        };
        if !changed {
            return;
        }
        self.recompute_open_conversation_finds(cx);
        self.conversation_views
            .thinking_disclosure_transition_generation = self
            .conversation_views
            .thinking_disclosure_transition_generation
            .wrapping_add(1);
        let generation = self
            .conversation_views
            .thinking_disclosure_transition_generation;
        let height = self
            .conversation_views
            .measured_thinking_details
            .get(&key)
            .copied();
        self.conversation_views
            .thinking_disclosure_transitions
            .insert(
                key.clone(),
                ThinkingDisclosureTransition {
                    expanded,
                    height,
                    generation,
                    started: false,
                },
            );
        if height.is_some() {
            self.start_thinking_disclosure_transition(&key, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn record_thinking_detail_height(
        &mut self,
        key: String,
        height: f32,
        cx: &mut Context<Self>,
    ) {
        if !height.is_finite() || height <= 0.0 {
            return;
        }
        let changed = self
            .conversation_views
            .measured_thinking_details
            .get(&key)
            .is_none_or(|previous| (previous - height).abs() > 0.5);
        if changed {
            if self.conversation_views.measured_thinking_details.len() >= 512 {
                self.conversation_views.measured_thinking_details.clear();
            }
            self.conversation_views
                .measured_thinking_details
                .insert(key.clone(), height);
        }
        let waiting = self
            .conversation_views
            .thinking_disclosure_transitions
            .get(&key)
            .is_some_and(|transition| transition.height.is_none());
        if waiting {
            if let Some(transition) = self
                .conversation_views
                .thinking_disclosure_transitions
                .get_mut(&key)
            {
                transition.height = Some(height);
            }
            self.start_thinking_disclosure_transition(&key, cx);
        } else if changed {
            self.notify_transcript_presentation(cx);
        }
    }

    pub(super) fn start_thinking_disclosure_transition(
        &mut self,
        key: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(transition) = self
            .conversation_views
            .thinking_disclosure_transitions
            .get_mut(key)
        else {
            return;
        };
        if transition.started || transition.height.is_none() {
            return;
        }
        transition.started = true;
        let generation = transition.generation;
        let key = key.to_string();
        self.notify_transcript_presentation(cx);
        cx.spawn(async move |shell, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;
            let _ = shell.update(cx, |shell, cx| {
                if shell
                    .conversation_views
                    .thinking_disclosure_transitions
                    .get(&key)
                    .is_some_and(|transition| transition.generation == generation)
                {
                    shell
                        .conversation_views
                        .thinking_disclosure_transitions
                        .remove(&key);
                    shell.notify_transcript_presentation(cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn record_thinking_step_height(
        &mut self,
        key: String,
        height: f32,
        cx: &mut Context<Self>,
    ) {
        if !height.is_finite() || height <= 0.0 {
            return;
        }
        let changed = self
            .conversation_views
            .measured_thinking_steps
            .get(&key)
            .is_none_or(|previous| (previous - height).abs() > 0.5);
        if changed {
            if self.conversation_views.measured_thinking_steps.len() >= 1_024 {
                self.conversation_views.measured_thinking_steps.clear();
            }
            self.conversation_views
                .measured_thinking_steps
                .insert(key, height);
            self.notify_transcript_presentation(cx);
        }
    }

    /// Wall-clock time the run behind these steps spent working, used by the
    /// work section's heading. Absent while the run is still going or when the
    /// backend never recorded a start.
    /// Wall-clock time the run behind these steps spent working, used by the
    /// work section's heading. Absent while the run is still going or when the
    /// backend never recorded a start.
    fn work_section_elapsed(
        &self,
        entries: &[backend_protocol::DisplayEntry],
        cx: &App,
    ) -> Option<Duration> {
        let run = self.run_by_id(entries.first()?.run_id, cx)?;
        let started = run.started_at?;
        let completed = run.completed_at?;
        (completed - started).to_std().ok()
    }

    /// Whether an activity step shows its detail. Steps are collapsed unless
    /// the reader opened them, or the step defaults open (a failed command).
    fn activity_step_expanded(&self, key: &str, default_expanded: bool) -> bool {
        !self.conversation_views.collapsed_step_entries.contains(key)
            && (default_expanded || self.conversation_views.expanded_step_entries.contains(key))
    }

    /// A heading inside the work section: its label, then the chevron that
    /// tells the reader the block below can be folded away. `disclosure` is
    /// `None` while the heading has nothing under it yet, because a chevron
    /// that opens onto nothing is not an affordance.
    fn activity_header_line(
        &self,
        label: AnyElement,
        disclosure: Option<bool>,
        motion: crate::motion::Motion,
    ) -> Div {
        div()
            .w_full()
            .min_w_0()
            .h(px(self.conversation_size(ACTIVITY_ROW_HEIGHT)))
            .flex()
            .items_center()
            .gap(px(ACTIVITY_CHEVRON_GAP))
            .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
            .line_height(px(self.conversation_size(ACTIVITY_ROW_LINE_HEIGHT)))
            .child(label)
            .when_some(disclosure, |line, expanded| {
                line.child(crate::icons::disclosure_chevron(
                    expanded,
                    15.0,
                    p::quiet_text(),
                    motion,
                ))
            })
    }

    /// One activity row: `verb summary`, on the prose column, with no card of
    /// its own. `detail` discloses under it when the row is open.
    #[allow(clippy::too_many_arguments)]
    fn activity_step(
        &self,
        key: &str,
        verb: AnyElement,
        summary: AnyElement,
        trailing: Option<AnyElement>,
        detail: Option<AnyElement>,
        expandable: bool,
        expanded: bool,
        motion: crate::motion::Motion,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggle_key = key.to_string();
        let shell = cx.weak_entity();
        let focus = self.transcript_control_focus(&format!("tool-{key}"), cx);
        let step_group = SharedString::from(format!("activity-step-{key}"));
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("activity-step-{key}")))
                    .group(step_group.clone())
                    .track_focus(&focus)
                    .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                    .w_full()
                    .min_w_0()
                    .h(px(self.conversation_size(ACTIVITY_ROW_HEIGHT)))
                    .flex()
                    .items_center()
                    .gap(px(ACTIVITY_VERB_GAP))
                    .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
                    .line_height(px(self.conversation_size(ACTIVITY_ROW_LINE_HEIGHT)))
                    .cursor_default()
                    .on_click(move |event: &ClickEvent, _window, cx| {
                        if !transcript_control_click(event) || !expandable {
                            return;
                        }
                        let _ = shell.update(cx, |shell, cx| {
                            shell.toggle_tool_detail(&toggle_key, expanded, cx);
                        });
                    })
                    // The chevron trails the summary rather than the row, so
                    // a step reads as one phrase. A step only advertises that
                    // it opens while the pointer is on it, so a settled
                    // transcript stays a plain list.
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(ACTIVITY_VERB_GAP))
                            .child(verb)
                            .child(summary)
                            .when(expandable, |line| {
                                line.child(
                                    div()
                                        .flex_none()
                                        .when(!expanded, |chevron| {
                                            chevron
                                                .opacity(0.0)
                                                .group_hover(step_group, |style| style.opacity(1.0))
                                        })
                                        .child(crate::icons::disclosure_chevron(
                                            expanded,
                                            15.0,
                                            p::quiet_text(),
                                            motion,
                                        )),
                                )
                            }),
                    )
                    .when_some(trailing, |row, trailing| {
                        row.child(div().flex_1()).child(trailing)
                    }),
            )
            .when_some(detail, |row, detail| {
                row.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .pt(px(ACTIVITY_DETAIL_GAP))
                        .pb(px(ACTIVITY_DETAIL_GAP))
                        .text_color(p::quiet_text())
                        .child(detail),
                )
            })
            .into_any_element()
    }

    /// Wrap one step in the height measurement the disclosure animation needs,
    /// plus the fade-and-grow it gets while the run is still streaming.
    fn measured_activity_step(
        &self,
        segment_key: &str,
        entry: &backend_protocol::DisplayEntry,
        tab_id: TabId,
        live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let step_key = format!("{segment_key}:{}", entry.key);
        let measured_step_height = self
            .conversation_views
            .measured_thinking_steps
            .get(&step_key)
            .copied();
        let content = self.rich_working_entry(tab_id, entry, live, cx);
        let measure_key = step_key.clone();
        let measure_shell = cx.weak_entity();
        let measurement = canvas(
            move |bounds, _window, cx| {
                let measured_height = f32::from(bounds.size.height);
                let key = measure_key.clone();
                let shell = measure_shell.clone();
                cx.defer(move |cx| {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.record_thinking_step_height(key, measured_height, cx);
                    });
                });
            },
            |_bounds, _measurement, _window, _cx| {},
        )
        .absolute()
        .inset_0();
        let row = div()
            .relative()
            .w_full()
            .min_w_0()
            .child(content)
            .child(measurement);
        if !live {
            return row.into_any_element();
        }
        let faded_row = row.with_animations(
            SharedString::from(format!("thinking-step-fade-{step_key}")),
            vec![
                Animation::new(Duration::from_millis(80)),
                Animation::new(Duration::from_millis(240)).with_easing(framer_ease_out),
            ],
            |row, stage, progress| {
                if stage == 0 {
                    row.opacity(0.0)
                } else {
                    row.opacity(progress)
                }
            },
        );
        let step = div().overflow_hidden().child(faded_row);
        let Some(height) = measured_step_height else {
            return step.h(px(0.0)).into_any_element();
        };
        step.h(px(height))
            .with_animation(
                SharedString::from(format!("thinking-step-height-{step_key}")),
                Animation::new(Duration::from_millis(240)),
                move |step, progress| {
                    step.h(px(height * approval_question_spring_progress(progress)))
                },
            )
            .into_any_element()
    }

    /// The body of an expanded work section. A reasoning step keeps its own
    /// heading with its prose under it; each stretch of tool calls collapses
    /// into one countable heading over a tight list of steps.
    fn activity_blocks(
        &self,
        tab_id: TabId,
        key: &str,
        entries: &[backend_protocol::DisplayEntry],
        live: bool,
        latest_plan: Option<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let locale = self.locale();
        let mut blocks = Vec::new();
        for run in activity_runs(entries) {
            let group = &entries[run.start..run.end];
            if run.kind == ActivityRunKind::Browser {
                blocks.extend(self.capture_card(tab_id, group, live, cx));
                continue;
            }
            if run.kind == ActivityRunKind::Message {
                blocks.extend(
                    group
                        .iter()
                        .map(|entry| self.work_section_message(tab_id, entry, cx)),
                );
                continue;
            }
            let exploration = run.kind == ActivityRunKind::Exploration;
            if run.grouped() {
                let Some(summary) = activity_group_summary(group, live, locale) else {
                    continue;
                };
                let group_key = run.key(key);
                let expanded = self.activity_step_expanded(&group_key, !exploration);
                let toggle_shell = cx.weak_entity();
                let label = div().min_w_0().flex().items_center();
                let label = if exploration && locale == Locale::Ja {
                    label
                        .child(activity_step_detail(
                            self.selectable_styled_text(tab_id, &summary.detail),
                        ))
                        .child(activity_step_verb(
                            self.selectable_styled_text_beside(tab_id, &summary.verb),
                        ))
                } else {
                    label
                        .gap(px(ACTIVITY_VERB_GAP))
                        .child(activity_step_verb(
                            self.selectable_styled_text(tab_id, &summary.verb),
                        ))
                        .child(activity_step_detail(
                            self.selectable_styled_text_beside(tab_id, &summary.detail),
                        ))
                };
                blocks.push(
                    self.activity_header_line(
                        label.into_any_element(),
                        Some(expanded),
                        crate::motion::Motion::new(150, tailwind_ease_out),
                    )
                    .id(SharedString::from(format!("activity-group-{group_key}")))
                    .track_focus(&self.transcript_control_focus(&format!("group-{group_key}"), cx))
                    .cursor_pointer()
                    .on_click(move |event: &ClickEvent, _, cx| {
                        if transcript_control_click(event) {
                            cx.stop_propagation();
                            let _ = toggle_shell.update(cx, |shell, cx| {
                                shell.toggle_tool_detail(&group_key, expanded, cx)
                            });
                        }
                    })
                    .into_any_element(),
                );
                if !expanded {
                    continue;
                }
            }
            let steps = group
                .iter()
                .enumerate()
                .map(|(i, entry)| {
                    // A snapshot can change height in place. Let it size
                    // naturally instead of clipping it to a step's entrance height.
                    if latest_plan == Some(run.start + i) {
                        return self.rich_working_entry(tab_id, entry, live, cx);
                    }
                    if let Some(items) = plan::todos(entry) {
                        return self.previous_plan_step(tab_id, entry, items, cx);
                    }
                    self.measured_activity_step(key, entry, tab_id, live, cx)
                })
                .collect::<Vec<_>>();
            blocks.push(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .children(steps)
                    .into_any_element(),
            );
        }
        blocks
    }

    /// A row a settled turn folded in with its work, in its original place:
    /// interim commentary reads as prose aligned with the steps around it, and
    /// any other row renders as it would in the transcript.
    fn work_section_message(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(entry) = display.normalized().filter(|entry| {
            matches!(
                entry.entry_type,
                backend_protocol::NormalizedEntryType::AssistantMessage
            )
        }) {
            return div()
                .w_full()
                .min_w_0()
                .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
                .line_height(px(self.conversation_body_line_height()))
                .child(self.markdown_body(tab_id, &entry.content, cx))
                .children(self.mentioned_svg_previews(tab_id, &entry.content, cx))
                .into_any_element();
        }
        // The transcript insets its rows by the prose padding the section
        // already applies.
        let inset = if self.is_edge() {
            0.0
        } else {
            CONVERSATION_MESSAGE_PADDING_X
        };
        div()
            .w_full()
            .min_w_0()
            .mx(px(-inset))
            .child(self.rich_entry(
                tab_id,
                display,
                ConversationEntryRenderContext {
                    show_actions: false,
                    allow_fork: false,
                    turn_timestamp: None,
                },
                cx,
            ))
            .into_any_element()
    }

    /// The work section's title. A settled turn is titled by how long it took
    /// and reads as ordinary transcript text; a running one shimmers letter by
    /// letter, which has no single layout to select against.
    fn work_section_label(
        &self,
        tab_id: TabId,
        key: &str,
        label_text: &str,
        live: bool,
    ) -> AnyElement {
        if !live
            || self
                .conversation_views
                .find
                .get(&tab_id)
                .is_some_and(|state| state.open && !state.query.is_empty())
        {
            return activity_step_verb(self.selectable_styled_text(tab_id, label_text))
                .into_any_element();
        }
        self.shimmer_label(key, label_text, Duration::from_millis(2_000))
    }

    /// A streaming label: one line, clamped to its column with an ellipsis,
    /// with a highlight sweeping left to right across it.
    fn shimmer_label(&self, key: &str, label_text: &str, duration: Duration) -> AnyElement {
        let text = SharedString::from(label_text.to_string());
        let (base, highlight) = if p::is_dark() {
            (p::hex(0x71717a), p::hex(0xffffff))
        } else {
            (p::hex(0xa1a1aa), p::hex(0x000000))
        };
        div()
            .min_w_0()
            .overflow_hidden()
            .line_clamp(1)
            .text_ellipsis()
            .text_color(base)
            .child(crate::motion::ambient::label(
                SharedString::from(format!("thinking-shimmer-{key}")),
                duration,
                move |progress| {
                    (
                        text.clone(),
                        shimmer_highlights(&text, base, highlight, progress),
                    )
                },
            ))
            .into_any_element()
    }

    pub(super) fn rich_thinking_steps(
        &self,
        tab_id: TabId,
        key: &str,
        entries: &[backend_protocol::DisplayEntry],
        presentation: ThinkingSegmentPresentation<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let _selection_scope = self.message_selection_scope(false);
        let ThinkingSegmentPresentation {
            latest_plan,
            live,
            awaiting_approval,
            label,
            settled,
        } = presentation;
        // A settled turn's work starts folded under its duration, the way a
        // finished turn reads; so does an earlier stretch of a running turn
        // once the plan it ended on is pinned below it.
        let pinned = settled || (!live && latest_plan.is_some());
        let expanded = self.work_section_expanded(key, awaiting_approval, pinned);
        let disclosure_transition = self
            .conversation_views
            .thinking_disclosure_transitions
            .get(key)
            .copied();
        let render_detail = !entries.is_empty() && (expanded || disclosure_transition.is_some());
        let toggle_key = key.to_string();
        let shell = cx.weak_entity();
        let focus_handle = self
            .conversation_views
            .thinking_focus_handles
            .borrow_mut()
            .entry(key.to_string())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let label_text = work_section_heading(
            live,
            expanded,
            label,
            self.work_section_elapsed(entries, cx),
            self.locale(),
        );
        let label = self.work_section_label(tab_id, key, &label_text, live);
        let detail = if render_detail {
            self.activity_blocks(tab_id, key, entries, live, latest_plan, cx)
        } else {
            Vec::new()
        };
        let detail_region = if render_detail {
            let measure_key = key.to_string();
            let measure_shell = cx.weak_entity();
            let measurement = canvas(
                move |bounds, _window, cx| {
                    let measured_height = f32::from(bounds.size.height);
                    let key = measure_key.clone();
                    let shell = measure_shell.clone();
                    cx.defer(move |cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            shell.record_thinking_detail_height(key, measured_height, cx);
                        });
                    });
                },
                |_bounds, _measurement, _window, _cx| {},
            )
            .absolute()
            .inset_0();
            // Reserve the prose inset inside the clip so a plan's hairline
            // can align with the request bubble on both sides.
            let inset = if self.is_edge() {
                0.0
            } else {
                CONVERSATION_MESSAGE_PADDING_X
            };
            let detail_content = div()
                .px(px(inset))
                .relative()
                .w_full()
                .min_w_0()
                .pt(px(ACTIVITY_HEADER_GAP))
                .flex()
                .flex_col()
                .gap(px(ACTIVITY_HEADER_GAP))
                .children(detail)
                .child(measurement);
            let detail_region = div()
                .mx(px(-inset))
                .min_w_0()
                .overflow_hidden()
                .child(detail_content);
            Some(match disclosure_transition {
                Some(transition) => {
                    let height = transition.height.unwrap_or(0.0);
                    let region =
                        detail_region.h(px(if transition.expanded { 0.0 } else { height }));
                    if transition.started {
                        region
                            .with_animation(
                                SharedString::from(format!(
                                    "thinking-toggle-{key}-{}",
                                    transition.generation
                                )),
                                Animation::new(Duration::from_millis(160))
                                    .with_easing(framer_spring_no_bounce_progress),
                                move |region, progress| {
                                    region.h(px(if transition.expanded {
                                        height * progress
                                    } else {
                                        height * (1.0 - progress)
                                    }))
                                },
                            )
                            .into_any_element()
                    } else {
                        region.into_any_element()
                    }
                }
                None => detail_region.into_any_element(),
            })
        } else {
            None
        };
        div()
            .w_full()
            .min_w_0()
            .px(px(if self.is_edge() {
                0.0
            } else {
                CONVERSATION_MESSAGE_PADDING_X
            }))
            .flex()
            .flex_col()
            .child(
                self.activity_header_line(
                    label,
                    (!entries.is_empty()).then_some(expanded),
                    crate::motion::Motion::new(80, framer_spring_no_bounce_progress),
                )
                .id(SharedString::from(format!("thinking-segment-{key}")))
                .track_focus(&focus_handle)
                .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                .key_context("ThinkingStepsToggle")
                .cursor_default()
                .on_click(move |event: &ClickEvent, window, cx| {
                    if !transcript_control_click(event) {
                        return;
                    }
                    focus_handle.focus(window, cx);
                    let _ = shell.update(cx, |shell, cx| {
                        shell.set_thinking_segment_expanded(
                            toggle_key.clone(),
                            !expanded,
                            pinned,
                            cx,
                        );
                    });
                }),
            )
            .when_some(detail_region, |card, detail| card.child(detail))
            .when(!render_detail, |section| {
                section.children(self.capture_card(tab_id, entries, live, cx))
            })
            .when_some(
                latest_plan.filter(|_| !live && !render_detail),
                |section, index| {
                    section.child(self.rich_working_entry(tab_id, &entries[index], false, cx))
                },
            )
            .into_any_element()
    }

    /// `live`: whether the entry's turn is still running.
    pub(super) fn rich_working_entry(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        live: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(entry) = display.normalized() else {
            return self.diagnostic_raw_log_entry(
                "working entry",
                &display.wire.to_string(),
                false,
            );
        };
        match &entry.entry_type {
            // Reasoning is the one step whose body is worth reading inline, so
            // it stands as its own heading with the prose under it rather than
            // as a foldable one-liner.
            backend_protocol::NormalizedEntryType::Thinking => div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(ACTIVITY_PROSE_GAP))
                .child(
                    div()
                        .h(px(self.conversation_size(ACTIVITY_ROW_HEIGHT)))
                        .flex()
                        .items_center()
                        .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
                        .line_height(px(self.conversation_size(ACTIVITY_ROW_LINE_HEIGHT)))
                        .child(activity_step_verb(self.selectable_styled_text(
                            tab_id,
                            self.locale().original_text(T::ThoughtLabel),
                        ))),
                )
                .when(!entry.content.trim().is_empty(), |block| {
                    block.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
                            .line_height(px(self.conversation_body_line_height()))
                            .child(self.markdown_body(tab_id, &entry.content, cx)),
                    )
                })
                .into_any_element(),
            backend_protocol::NormalizedEntryType::ToolUse {
                tool_name,
                action_type,
                status,
            } => self.rich_tool_entry(
                tab_id,
                display,
                tool_name,
                action_type,
                &tool_status_in_turn(status, live),
                cx,
            ),
            _ => self.diagnostic_raw_log_entry("working entry", &display.wire.to_string(), false),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn rich_tool_entry(
        &self,
        tab_id: TabId,
        display: &backend_protocol::DisplayEntry,
        tool_name: &str,
        action: &backend_protocol::ActionType,
        status: &backend_protocol::NormalizedToolStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let backend_protocol::ActionType::PlanPresentation { plan } = action {
            return self.plan_presentation_card(tab_id, &display.key, plan, status, cx);
        }
        if let backend_protocol::ActionType::TodoManagement { todos, .. } = action {
            return self.plan_card(tab_id, &display.key, todos, true, cx);
        }
        if tool_name == "AskUserQuestion" {
            if let backend_protocol::ActionType::Tool {
                arguments, result, ..
            } = action
            {
                return self.rich_question_tool_entry(
                    tab_id,
                    arguments.as_ref(),
                    result.as_ref(),
                    status,
                    cx,
                );
            }
        }
        let (summary, mut detail) = tool_action_summary(action, tool_name, self.locale());
        // The step names its file the short way; the link and tooltip keep the full path.
        let file_path = match action {
            backend_protocol::ActionType::FileRead { path }
            | backend_protocol::ActionType::FileEdit { path, .. } => Some(path.clone()),
            _ => None,
        };
        let summary = match &file_path {
            Some(path) => self.transcript_file_path(display.run_id, path, cx),
            None => summary,
        };
        if matches!(action, backend_protocol::ActionType::FileRead { .. })
            && detail.trim().is_empty()
        {
            detail = display
                .normalized()
                .map(|entry| entry.content.trim().to_string())
                .unwrap_or_default();
        }
        let expandable = !detail.trim().is_empty();
        let expanded = expandable
            && self
                .activity_step_expanded(&display.key, tool_should_default_expand(action, status));
        let summary_key = display.key.clone();
        let summary_shell = cx.weak_entity();
        let now = ShellHost::now(cx);
        let summary_action = conversation_tool_link_action(action)
            .filter(|_| !matches!(action, backend_protocol::ActionType::FileEdit { .. }))
            .and_then(|action| {
                self.resolved_conversation_links(
                    tab_id,
                    vec![ConversationLink {
                        hit_range: 0..summary.len(),
                        action,
                    }],
                    now,
                    cx,
                )
                .into_iter()
                .next()
                .map(|link| link.action)
            });
        let task_run_id = display.run_id;
        let status_detail = tool_status_detail(status, self.locale());
        let (status_label, status_color) = tool_status_presentation(status, self.locale());
        let show_status_label = show_tool_status(action, status);
        let verb = activity_step_verb(self.selectable_styled_text(
            tab_id,
            &tool_action_label(action, tool_name, status, self.locale()),
        ))
        .into_any_element();
        let summary = activity_step_detail(self.selectable_styled_text_beside(tab_id, &summary))
            .id(SharedString::from(format!(
                "activity-step-summary-{summary_key}"
            )))
            .when(
                matches!(
                    action,
                    backend_protocol::ActionType::FileEdit { .. }
                        | backend_protocol::ActionType::FileRead { .. }
                ),
                |label| {
                    label
                        .h(px(self.conversation_size(20.0)))
                        .px(px(5.0))
                        .rounded(px(5.0))
                        .bg(if expanded { p::pressed() } else { p::hover() })
                        .font_family(p::MONO_FONT)
                        .text_size(px(self.conversation_size(12.0)))
                        .text_color(p::muted())
                        .cursor_pointer()
                        .hover(|s| s.bg(p::pressed()).text_color(p::text()))
                },
            )
            .when_some(summary_action, |label, action| {
                let tooltip = match &action {
                    ConversationLinkAction::File(path) | ConversationLinkAction::External(path) => {
                        path.clone()
                    }
                    _ => String::new(),
                };
                let focus =
                    self.transcript_control_focus(&format!("file-summary-{summary_key}"), cx);
                label
                    .track_focus(&focus)
                    .focus_visible(|style| p::focus_ring_style(style).bg(p::hover()))
                    .tooltip_text(cx, tooltip, ui_core::MOTION.tooltip_delay)
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.82))
                    .on_click(move |event: &ClickEvent, _window, cx| {
                        if !transcript_control_click(event) {
                            return;
                        }
                        cx.stop_propagation();
                        let opener = crate::external_navigation::LinkOpener::for_click(event, cx);
                        let _ = summary_shell.update(cx, |shell, cx| {
                            shell.activate_conversation_link(
                                tab_id,
                                action.clone(),
                                Some(task_run_id),
                                opener,
                                cx,
                            );
                        });
                    })
            })
            .into_any_element();
        let summary = match (action, file_path) {
            // The edit step's file opens in its card, not as a link; the
            // tooltip keeps the full path the shortened label leaves out.
            (backend_protocol::ActionType::FileEdit { changes, .. }, Some(path)) => div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(summary)
                .children(edit_count_labels(changes))
                .tooltip_text(cx, path, ui_core::MOTION.tooltip_delay)
                .into_any_element(),
            _ => summary,
        };
        let trailing = show_status_label.then(|| {
            div()
                .flex_none()
                .text_size(px(11.0))
                .text_color(status_color)
                .child(self.selectable_styled_text_beside(tab_id, status_label))
                .into_any_element()
        });
        let detail = (expanded || status_detail.is_some()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .when_some(status_detail, |block, status_detail| {
                    block.child(
                        div()
                            .text_size(px(12.0))
                            .line_height(px(18.0))
                            .text_color(status_color)
                            .child(self.selectable_styled_text(tab_id, &status_detail)),
                    )
                })
                .when(expanded, |block| {
                    block.child(self.tool_detail_card(tab_id, display, action, &detail, cx))
                })
                .into_any_element()
        });
        self.activity_step(
            &display.key,
            verb,
            summary,
            trailing,
            detail,
            expandable,
            expanded,
            crate::motion::Motion::new(
                150,
                if matches!(
                    action,
                    backend_protocol::ActionType::PlanPresentation { .. }
                ) {
                    tailwind_ease_out
                } else {
                    crate::motion::ui_standard_ease
                },
            ),
            cx,
        )
    }

    pub(super) fn rich_question_tool_entry(
        &self,
        tab_id: TabId,
        arguments: Option<&serde_json::Value>,
        result: Option<&backend_protocol::ToolResult>,
        status: &backend_protocol::NormalizedToolStatus,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Claude keeps the AskUserQuestion transcript row at `Created` until
        // the user answers while the live question arrives on the approvals
        // feed; pair it back so a waiting question does not read Interrupted.
        let live_approval_id = match status {
            backend_protocol::NormalizedToolStatus::PendingApproval { approval_id, .. } => {
                Some(approval_id.clone())
            }
            backend_protocol::NormalizedToolStatus::Created
            | backend_protocol::NormalizedToolStatus::Unknown
                if result.is_none() =>
            {
                let prompts = self.approvals_for_tab(tab_id, cx);
                crate::approval_ui::matching_question_approval_id(arguments, &prompts)
            }
            _ => None,
        };
        let effective_status;
        let (effective_status, panel_visible, submitting) = match &live_approval_id {
            Some(approval_id) => {
                let status = match status {
                    backend_protocol::NormalizedToolStatus::PendingApproval { .. } => status,
                    _ => {
                        effective_status =
                            backend_protocol::NormalizedToolStatus::PendingApproval {
                                approval_id: approval_id.clone(),
                                requested_at: String::new(),
                                timeout_at: String::new(),
                            };
                        &effective_status
                    }
                };
                (
                    status,
                    self.session_ui.approval_flows.contains_key(approval_id)
                        && self.composer_question_id(tab_id, cx).as_ref() != Some(approval_id),
                    self.session_ui.approval_submitting.contains(approval_id)
                        || self.session_ui.approval_completed.contains(approval_id),
                )
            }
            None => (status, false, false),
        };
        match question_tool_presentation(
            self.locale(),
            arguments,
            result,
            effective_status,
            panel_visible,
            submitting,
        ) {
            QuestionToolPresentation::Asking => div()
                .min_w_0()
                .h(px(self.conversation_size(ACTIVITY_ROW_HEIGHT)))
                .flex()
                .items_center()
                .gap(px(ACTIVITY_VERB_GAP))
                .text_size(px(self.conversation_size(CONVERSATION_BODY_FONT_SIZE)))
                .line_height(px(self.conversation_size(ACTIVITY_ROW_LINE_HEIGHT)))
                .child(div().flex_none().child(self.shimmer_label(
                    "asking-question",
                    if self.locale() == Locale::Ja {
                        "質問しています"
                    } else {
                        "Asking"
                    },
                    Duration::from_millis(1_500),
                )))
                .when_some(
                    plan::question_summary(arguments, self.locale()),
                    |row, label| {
                        row.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(p::quiet_text())
                                .child(label),
                        )
                    },
                )
                .into_any_element(),
            QuestionToolPresentation::Status { label, status } => div()
                .min_h(px(24.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(div().flex_none().child(label))
                .when_some(status, |row, status| {
                    let mut separator = p::muted();
                    separator.a *= 0.5;
                    row.child(div().flex_none().text_color(separator).child("•"))
                        .child(
                            div()
                                .id("question-tool-status")
                                .min_w_0()
                                .truncate()
                                .tooltip_text(
                                    cx,
                                    status.clone(),
                                    ui_core::MOTION.tooltip_dense_delay,
                                )
                                .child(status),
                        )
                })
                .into_any_element(),
            QuestionToolPresentation::Answers(answers) => {
                let plural = answers.len() != 1;
                let rows = answers.into_iter().map(|(question, answer)| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .text_size(px(12.0))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p::text())
                                .child(question),
                        )
                        .child(div().text_color(p::muted()).child(answer))
                });
                div()
                    .mx(px(8.0))
                    .overflow_hidden()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::hover())
                    .child(
                        div()
                            .h(px(28.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(10.0))
                            .border_b_1()
                            .border_color(p::card_border())
                            .text_size(px(12.0))
                            .text_color(p::muted())
                            .child(icon("circle-help", 14.0, p::muted()))
                            .child(if plural { "Answers" } else { "Answer" }),
                    )
                    .child(
                        div()
                            .p(px(10.0))
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .children(rows),
                    )
                    .into_any_element()
            }
        }
    }

    /// The conversation surface with nothing to show yet: hydration status and,
    /// when the local backend is unreachable, its retry affordance.
    pub(super) fn conversation_empty_state(&self, cx: &mut Context<Self>) -> AnyElement {
        let can_retry_backend = matches!(self.hydration, HydrationState::Degraded(_));
        let retry_shell = cx.weak_entity();
        let (title, detail) = hydration_empty_state_copy(&self.hydration);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(7.0))
                    .child(div().text_size(px(15.0)).child(title))
                    .child(
                        div()
                            .max_w(px(440.0))
                            .text_center()
                            .text_size(px(12.0))
                            .text_color(p::muted())
                            .child(detail),
                    )
                    .when_some(self.hydration_error(), |content, error| {
                        content.child(
                            div()
                                .max_w(px(520.0))
                                .mt(px(4.0))
                                .text_center()
                                .text_size(px(11.0))
                                .text_color(p::deleted())
                                .child(error),
                        )
                    })
                    .when(can_retry_backend, |content| {
                        content.child(
                            div()
                                .id("backend-retry")
                                .mt(px(5.0))
                                .h(px(28.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .rounded(px(6.0))
                                .border_1()
                                .border_color(p::card_border())
                                .px(px(10.0))
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(p::text())
                                .hover(|style| style.bg(p::hover()))
                                .on_click(move |_event, _window, cx| {
                                    let _ = retry_shell.update(cx, |shell, cx| {
                                        shell.lifecycle(
                                            ui_core::host::Lifecycle::RestartBackend,
                                            cx,
                                        );
                                        shell.hydration = HydrationState::LoadingMetadata;
                                        cx.notify();
                                    });
                                })
                                .child(icon("refresh-cw", 12.0, p::muted()))
                                .child("Retry local backend"),
                        )
                    }),
            )
            .into_any_element()
    }

    pub(super) fn hydration_error(&self) -> Option<String> {
        match &self.hydration {
            HydrationState::Degraded(reason) => Some(reason.clone()),
            _ => None,
        }
    }

    pub(super) fn composer_image_previews(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.image_uploads
            .get(&tab_id)
            .into_iter()
            .flatten()
            .cloned()
            .map(|item| {
                let client_id = item.client_id;
                let retry_shell = cx.weak_entity();
                let image = crate::user_images::user_img(item.preview.0)
                    .w_full()
                    .h(px(80.0))
                    .object_fit(ObjectFit::Cover);
                let status = item.status.clone();
                let remove_status = status.clone();
                div()
                    .id(SharedString::from(format!(
                        "composer-image-{tab_id}-{client_id}"
                    )))
                    .relative()
                    .w(px(112.0))
                    .min_w(px(112.0))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::canvas())
                    .child(
                        div()
                            .relative()
                            .h(px(80.0))
                            .w_full()
                            .overflow_hidden()
                            .child(image)
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "remove-composer-image-{tab_id}-{client_id}"
                                    )))
                                    .absolute()
                                    .right(px(4.0))
                                    .top(px(4.0))
                                    .size(px(20.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.0))
                                    .bg(p::alpha(0xFFFFFF, 0.78))
                                    .cursor_pointer()
                                    .hover(|style| style.bg(p::card_bg()))
                                    .on_click(cx.surface_listener(
                                        move |shell, event: &ClickEvent, _window, cx| {
                                            if event.standard_click() {
                                                cx.stop_propagation();
                                                shell.remove_image_upload(tab_id, client_id, cx);
                                            }
                                        },
                                    ))
                                    .child(icon("x", 12.0, p::muted())),
                            )
                            .when(
                                matches!(
                                    remove_status,
                                    ImageUploadStatus::Uploading
                                        | ImageUploadStatus::WaitingForRuns
                                ),
                                |image_box| {
                                    image_box.child(
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .bg(p::alpha(0xFFFFFF, 0.5))
                                            .child(crate::icons::spinner(16.0, p::blue())),
                                    )
                                },
                            ),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(4.0))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .text_size(px(10.0))
                            .child(div().truncate().child(item.name))
                            .when(
                                matches!(
                                    status,
                                    ImageUploadStatus::Uploading
                                        | ImageUploadStatus::WaitingForRuns
                                ),
                                |body| {
                                    body.child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(p::muted())
                                            .child(self.text(T::UploadsUploadingStatus)),
                                    )
                                },
                            )
                            .when_some(
                                match status {
                                    ImageUploadStatus::Error(error) => Some(error),
                                    _ => None,
                                },
                                move |body, error| {
                                    body.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .text_size(px(11.0))
                                            .text_color(p::error_text())
                                            .child(icon("triangle-alert", 12.0, p::error_text()))
                                            .child(self.text(T::UploadsFailedStatus)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .line_height(px(13.0))
                                            .text_color(p::error_text())
                                            .child(error),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "retry-composer-image-{tab_id}-{client_id}"
                                            )))
                                            .h(px(24.0))
                                            .px(px(8.0))
                                            .flex()
                                            .items_center()
                                            .rounded(px(5.0))
                                            .bg(p::pressed())
                                            .cursor_pointer()
                                            .hover(|style| style.bg(p::hover()))
                                            .on_click(move |event: &ClickEvent, _window, cx| {
                                                if event.standard_click() {
                                                    cx.stop_propagation();
                                                    let _ = retry_shell.update(cx, |shell, cx| {
                                                        shell.retry_image_upload(
                                                            tab_id, client_id, cx,
                                                        );
                                                    });
                                                }
                                            })
                                            .child(self.text(T::UploadsRetryButton)),
                                    )
                                },
                            ),
                    )
                    .into_any_element()
            })
            .collect()
    }

    pub(super) fn composer_tools_popover(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.surfaces.render(
            format!("composer-tools-{tab_id}"),
            (self.composer_tools_menu == Some(tab_id)).then_some(()),
            POPUP_DURATION,
            |()| {
                let photos_shell = cx.weak_entity();
                let skills_shell = photos_shell.clone();
                let files_shell = photos_shell.clone();
                let sessions_shell = photos_shell.clone();
                let automation_shell = photos_shell.clone();
                let has_task = self.task_id_for_tab(tab_id).is_some();
                div()
                    .absolute()
                    .left(px(0.0))
                    .bottom(px(46.0))
                    .w(px(224.0))
                    .p(px(4.0))
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .child(composer_tools_row(
                        "composer-add-photos",
                        "image",
                        self.text(T::AddPhotosLabel),
                        false,
                        move |event, _window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                let _ = photos_shell.update(cx, |shell, cx| {
                                    shell.choose_composer_images(tab_id, cx);
                                });
                            }
                        },
                    ))
                    .child(
                        div()
                            .my(px(4.0))
                            .mx(px(4.0))
                            .h(px(1.0))
                            .bg(p::card_border()),
                    )
                    .child(composer_tools_row(
                        "composer-add-skill",
                        "book-open",
                        self.text(T::HomeSkills),
                        true,
                        move |event, window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                let _ = skills_shell.update(cx, |shell, cx| {
                                    shell.open_composer_context_category(
                                        tab_id,
                                        ComposerPopoverView::Skills,
                                        window,
                                        cx,
                                    );
                                });
                            }
                        },
                    ))
                    .child(composer_tools_row(
                        "composer-add-files",
                        "folder",
                        "Files & Folders",
                        true,
                        move |event, window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                let _ = files_shell.update(cx, |shell, cx| {
                                    shell.open_composer_context_category(
                                        tab_id,
                                        ComposerPopoverView::Files,
                                        window,
                                        cx,
                                    );
                                });
                            }
                        },
                    ))
                    .child(composer_tools_row(
                        "composer-add-session",
                        "messages-square",
                        self.text(T::CommandPaletteSessions),
                        true,
                        move |event, window, cx| {
                            if event.standard_click() {
                                cx.stop_propagation();
                                let _ = sessions_shell.update(cx, |shell, cx| {
                                    shell.open_composer_context_category(
                                        tab_id,
                                        ComposerPopoverView::Sessions,
                                        window,
                                        cx,
                                    );
                                });
                            }
                        },
                    ))
                    .when(has_task, |menu| {
                        menu.child(
                            div()
                                .my(px(4.0))
                                .mx(px(4.0))
                                .h(px(1.0))
                                .bg(p::card_border()),
                        )
                        .child(composer_tools_row(
                            "composer-make-automation",
                            "calendar-check",
                            self.text(T::AutomationMakeFromSession),
                            false,
                            move |event, window, cx| {
                                if event.standard_click() {
                                    cx.stop_propagation();
                                    let _ = automation_shell.update(cx, |shell, cx| {
                                        shell.make_automation_from_session(tab_id, window, cx);
                                    });
                                }
                            },
                        ))
                    })
                    .popup_motion(PopupSide::Top)
            },
        )
    }

    pub(super) fn runtime_menu_popover(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let profile = self.profile_for_tab(tab_id, cx)?.clone();
        self.surfaces.render(
            format!("runtime-{tab_id}"),
            self.runtime_menu.filter(|menu| menu.tab_id == tab_id),
            POPUP_DURATION,
            |state| {
                let items = self.runtime_menu_items(state, cx);
                let locks = self.executor_locks(tab_id, cx);
                let show_model_search = state.view == RuntimeMenuView::Model;
                let searching = !self.runtime_model_query(tab_id).is_empty();
                let model_search = show_model_search.then(|| {
                    self.runtime_model_search_inputs
                        .get(&tab_id)
                        .expect("mounted session owns a model search input")
                        .clone()
                });
                let shell = cx.weak_entity();
                let mut rows = items
                    .into_iter()
                    .enumerate()
                    .map(|(index, item)| {
                        let selected_row = index == state.active_index;
                        let disabled = matches!(
                            &item,
                            RuntimeMenuItem::Model(model)
                                if locks.model_locked
                                    || (locks.runtime_locked && model.executor != profile.executor)
                        ) || matches!(&item, RuntimeMenuItem::Effort(_) | RuntimeMenuItem::Speed(_) if locks.model_locked)
                            || matches!(&item, RuntimeMenuItem::Heading(_));
                        let hover_shell = shell.clone();
                        let click_shell = shell.clone();
                        let click_item = item.clone();
                        let row = div()
                            .id(SharedString::from(format!("runtime-menu-{tab_id}-{index}")))
                            .w_full()
                            .min_h(px(30.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .px(px(8.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .text_size(px(12.0))
                            .when(disabled, |row| row.opacity(0.38).cursor_not_allowed())
                            .when(matches!(&item, RuntimeMenuItem::Model(model) if locks.runtime_locked && model.executor != profile.executor), |row| row.tooltip_text(cx, self.text(T::ModelSwitchRuntimeLocked), ui_core::MOTION.tooltip_dense_delay))
                            .when(!disabled, |row| {
                                row.cursor_pointer().hover(|style| style.bg(p::hover()))
                            })
                            .when(selected_row && !disabled, |row| row.bg(p::hover()))
                            .on_hover(move |hovering, _window, cx| {
                                if *hovering && !disabled {
                                    let _ = hover_shell.update(cx, |shell, cx| {
                                        if let Some(menu) = shell.runtime_menu.as_mut() {
                                            menu.active_index = index;
                                            cx.notify();
                                        }
                                    });
                                }
                            })
                            .on_click(move |event: &ClickEvent, window, cx| {
                                if event.standard_click() && !disabled {
                                    cx.stop_propagation();
                                    let _ = click_shell.update(cx, |shell, cx| {
                                        shell.activate_runtime_menu_item(
                                            tab_id,
                                            click_item.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                }
                            });
                        match item {
                            RuntimeMenuItem::Axis { label, value, .. } => row
                                .child(div().flex_1().child(label))
                                .child(div().text_color(p::muted()).child(value))
                                .child(icon("chevron-right", 13.0, p::muted()))
                                .into_any_element(),
                            RuntimeMenuItem::Back(label) => row
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .child(icon("arrow-left", 13.0, p::muted()))
                                .child(label)
                                .into_any_element(),
                            RuntimeMenuItem::Heading(provider) => div()
                                .id(SharedString::from(format!("runtime-menu-{tab_id}-{index}")))
                                .px(px(8.0))
                                .pt(px(8.0))
                                .pb(px(2.0))
                                .text_size(px(10.0))
                                .text_color(p::muted())
                                .child(provider)
                                .into_any_element(),
                            RuntimeMenuItem::Model(model) => {
                                let active = profile.executor == model.executor
                                    && profile.model.as_deref() == Some(model.value.as_str());
                                // The rail names the runtime and Pi's
                                // headings name the provider; only search
                                // results mix runtimes and need both.
                                let detail = if searching {
                                    Some(format!(
                                        "{} · {}",
                                        runtime_options::runtime_label(model.executor),
                                        model.description.unwrap_or_default()
                                    ))
                                } else if model.executor == BaseCodingAgent::Pi {
                                    None
                                } else {
                                    model.description
                                };
                                let executor = model.executor.to_string();
                                let logo = agent_logo(Some(&executor), 14.0, p::muted())
                                    .expect("every typed runtime has a brand mark");
                                row.items_start()
                                    .when(searching, |row| row.child(logo))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .child(div().truncate().child(model.label))
                                            .when_some(detail, |column, detail| {
                                                column.child(
                                                    div()
                                                        .truncate()
                                                        .text_size(px(10.0))
                                                        .text_color(p::muted())
                                                        .child(detail),
                                                )
                                            }),
                                    )
                                    .when(active, |row| row.child(icon("check", 14.0, p::text())))
                                    .into_any_element()
                            }
                            RuntimeMenuItem::Effort(effort) => {
                                let label = runtime_options::reasoning_label(Some(&effort));
                                let active = profile.reasoning_effort.as_ref() == Some(&effort);
                                row.child(icon("sparkles", 14.0, p::muted()))
                                    .child(div().flex_1().child(label))
                                    .when(active, |row| row.child(icon("check", 14.0, p::text())))
                                    .into_any_element()
                            }
                            RuntimeMenuItem::Speed(speed) => {
                                let (label, description) = match speed {
                                    SpeedMode::Standard => ("Standard", "Default speed"),
                                    SpeedMode::Fast => ("Fast", "Faster output, more usage"),
                                };
                                let active = profile.speed == Some(speed)
                                    || (profile.speed.is_none() && speed == SpeedMode::Standard);
                                row.items_start()
                                    .child(
                                        div().flex_1().flex().flex_col().child(label).child(
                                            div()
                                                .text_size(px(10.0))
                                                .text_color(p::muted())
                                                .child(description),
                                        ),
                                    )
                                    .when(active, |row| row.child(icon("check", 14.0, p::text())))
                                    .into_any_element()
                            }
                        }
                    })
                    .collect::<Vec<_>>();
                let back_row = (state.view != RuntimeMenuView::Root && !rows.is_empty())
                    .then(|| rows.remove(0));
                let empty_models = state.view == RuntimeMenuView::Model && rows.is_empty();
                let divider = || {
                    div()
                        .mx(px(4.0))
                        .my(px(3.0))
                        .h(px(1.0))
                        .bg(p::card_border())
                };
                let menu = div()
                    .absolute()
                    .when(self.focus_bar.is_some(), |menu| menu.right(px(48.)).bottom(relative(1.)).mb(px(8.)))
                    .when(self.focus_bar.is_none(), |menu| menu.left(px(48.)).bottom(px(46.)))
                    .occlude()
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg());
                let Some(search) = model_search else {
                    return menu
                        .w(px(292.0))
                        .child(super::render::ViewportHeightLimit {
                            inset: 0.0,
                            fraction: 0.4,
                            maximum: f32::MAX,
                            element: div()
                                .id(SharedString::from(format!("runtime-menu-list-{tab_id}")))
                                .overflow_y_scroll()
                                .p(px(4.0))
                                .when_some(back_row, |menu, back| menu.child(back).child(divider()))
                                .children(rows),
                        })
                        .popup_motion(PopupSide::Top);
                };

                // Model view: a runtime rail beside the selected runtime's
                // models. The list is the scroll handle's only content so the
                // highlighted row can be revealed by index.
                if self.runtime_menu_reveal_active.take() && state.active_index > 0 {
                    self.runtime_menu_scroll.scroll_to_item(state.active_index - 1);
                }
                let rail = runtime_options::picker_runtimes(&self.picker_models(tab_id, cx))
                    .into_iter()
                    .map(|runtime| {
                        let selected = !searching && runtime == state.runtime;
                        let unavailable = locks.runtime_locked && runtime != profile.executor;
                        let click_shell = shell.clone();
                        let executor = runtime.to_string();
                        div()
                            .id(SharedString::from(format!("runtime-rail-{tab_id}-{executor}")))
                            .size(px(32.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(7.0))
                            .when(selected, |tab| tab.bg(p::hover()))
                            .when(unavailable, |tab| tab.opacity(0.35).cursor_not_allowed())
                            .when(!unavailable, |tab| {
                                tab.cursor_pointer().hover(|style| style.bg(p::hover()))
                            })
                            .tooltip_text(
                                cx,
                                if unavailable {
                                    self.text(T::ModelSwitchRuntimeLocked)
                                } else {
                                    runtime_options::runtime_label(runtime)
                                },
                                ui_core::MOTION.tooltip_dense_delay,
                            )
                            .on_click(move |event: &ClickEvent, _window, cx| {
                                if event.standard_click() && !unavailable {
                                    cx.stop_propagation();
                                    let _ = click_shell.update(cx, |shell, cx| {
                                        shell.select_runtime_menu_runtime(tab_id, runtime, cx);
                                    });
                                }
                            })
                            .child(
                                agent_logo(
                                    Some(&executor),
                                    16.0,
                                    if selected { p::text() } else { p::muted() },
                                )
                                .expect("every typed runtime has a brand mark"),
                            )
                    })
                    .collect::<Vec<_>>();
                menu.w(px(380.0))
                    .child(div().p(px(4.0)).when_some(back_row, |header, back| header.child(back)))
                    .child(div().h(px(1.0)).bg(p::card_border()))
                    .child(super::render::ViewportHeightLimit {
                        inset: 0.0,
                        fraction: if self.focus_bar.is_some() { 0.53 } else { 0.5 },
                        maximum: 380.0,
                        element: div()
                            .h(px(380.0))
                            .flex()
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(44.0))
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(2.0))
                                    .py(px(6.0))
                                    .border_r_1()
                                    .border_color(p::card_border())
                                    .children(rail),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        input_chrome(&search, cx)
                                            .flex_none()
                                            .h(px(32.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(7.0))
                                            .mx(px(8.0))
                                            .mt(px(6.0))
                                            .mb(px(3.0))
                                            .px(px(8.0))
                                            .rounded(px(5.0))
                                            .border_1()
                                            .border_color(p::card_border())
                                            .child(icon("search", 13.0, p::muted()))
                                            .child(div().min_w_0().flex_1().child(search)),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!(
                                                "runtime-menu-list-{tab_id}-{}",
                                                if searching {
                                                    "search".to_string()
                                                } else {
                                                    state.runtime.to_string()
                                                }
                                            )))
                                            .min_h_0()
                                            .flex_1()
                                            .overflow_y_scroll()
                                            .track_scroll(&self.runtime_menu_scroll)
                                            .px(px(4.0))
                                            .pb(px(4.0))
                                            .when(empty_models, |list| {
                                                list.child(
                                                    div()
                                                        .px(px(8.0))
                                                        .py(px(8.0))
                                                        .text_center()
                                                        .text_size(px(11.0))
                                                        .text_color(p::muted())
                                                        .child(self.text(T::ModelSelectorEmpty)),
                                                )
                                            })
                                            .children(rows),
                                    ),
                            ),
                    })
                    .popup_motion(PopupSide::Top)
            },
        )
    }

    pub(super) fn composer_popover(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let state = self.composer_popovers.get(&tab_id)?;
        let items = Rc::new(self.composer_popover_items(tab_id, cx));
        let show_back = state.kind == ComposerSuggestionKind::At
            && state.view != ComposerPopoverView::Categories;
        let back = usize::from(show_back);
        if self.composer_popover_reveal_active.take() && state.active_index < items.len() {
            self.composer_popover_scroll
                .scroll_to_item(state.active_index + back, ScrollStrategy::Nearest);
        }
        let search = matches!(
            state.view,
            ComposerPopoverView::Runtime
                | ComposerPopoverView::Model
                | ComposerPopoverView::Reasoning
        )
        .then(|| self.composer_setting_search_inputs.get(&tab_id).cloned())
        .flatten();
        let list = if items.is_empty() {
            let empty_message = composer_popover_empty_message(
                state.kind,
                state.view,
                state.loading,
                state.error.as_deref(),
                &state.query,
                self.locale(),
            );
            div()
                .p(px(4.0))
                .when(show_back, |list| {
                    list.child(self.composer_popover_back_row(tab_id, cx))
                })
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(6.0))
                        .text_size(px(13.0))
                        .text_color(p::muted())
                        .child(empty_message),
                )
                .into_any_element()
        } else {
            // Only the rows in view are built: a project can hold thousands
            // of sessions, and the popover repaints on every keystroke.
            let shell = cx.weak_entity();
            uniform_list(
                SharedString::from(format!("composer-popover-list-{tab_id}")),
                items.len() + back,
                move |range, _window, cx| {
                    shell
                        .update(cx, |shell, cx| {
                            let active = shell
                                .composer_popovers
                                .get(&tab_id)
                                .map_or(0, |state| state.active_index);
                            let profile = shell.profile_for_tab(tab_id, cx).cloned();
                            range
                                .map(|row| match row.checked_sub(back) {
                                    None => shell.composer_popover_back_row(tab_id, cx),
                                    Some(index) => shell.composer_popover_row(
                                        tab_id,
                                        index,
                                        items[index].clone(),
                                        index == active,
                                        profile.as_ref(),
                                        cx,
                                    ),
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_else(|_| Vec::new())
                },
            )
            .with_sizing_behavior(ListSizingBehavior::Infer)
            .track_scroll(&self.composer_popover_scroll)
            .w_full()
            .max_h(px(320.0))
            .p(px(4.0))
            .into_any_element()
        };
        Some(
            div()
                .absolute()
                .left(px(0.0))
                .bottom(relative(1.0))
                .mb(px(8.0))
                .w_full()
                .max_w(px(448.0))
                .max_h(px(320.0))
                .overflow_hidden()
                .rounded(px(12.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::card_bg())
                .when(state.kind == ComposerSuggestionKind::Skill, |panel| {
                    panel.child(
                        div()
                            .px(px(10.0))
                            .py(px(6.0))
                            .border_b_1()
                            .border_color(p::card_border())
                            .text_size(px(11.0))
                            .text_color(p::muted())
                            .child(self.text(T::HomeSkills)),
                    )
                })
                .when_some(search, |panel, search| {
                    panel.child(
                        input_chrome(&search, cx)
                            .m(px(8.0))
                            .p(px(6.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(p::card_border())
                            .child(AnyView::from(search)),
                    )
                })
                .child(list)
                .into_any_element(),
        )
    }

    /// The row that leaves a category for the category list.
    fn composer_popover_back_row(&self, tab_id: TabId, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(SharedString::from(format!(
                "composer-popover-back-{tab_id}"
            )))
            .h(px(28.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .text_size(px(13.0))
            .text_color(p::muted())
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()))
            .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                if event.standard_click() {
                    cx.stop_propagation();
                    if let Some(state) = shell.composer_popovers.get_mut(&tab_id) {
                        state.view = ComposerPopoverView::Categories;
                        state.active_index = 0;
                        cx.notify();
                    }
                    shell.focus_composer_setting_search(tab_id, window, cx);
                }
            }))
            .child(icon("arrow-left", 14.0, p::muted()))
            .child(self.text(T::FeedbackComposeBack))
            .into_any_element()
    }

    /// One suggestion of the popover, one line tall like every other row.
    fn composer_popover_row(
        &self,
        tab_id: TabId,
        index: usize,
        item: ComposerPopoverItem,
        selected: bool,
        profile: Option<&ExecutorProfileId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let click_item = item.clone();
        let row = div()
            .id(SharedString::from(format!(
                "composer-popover-{tab_id}-{index}"
            )))
            .debug_selector(|| format!("composer-popover-row-{index}"))
            .w_full()
            .h(px(28.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .text_size(px(13.0))
            .cursor_pointer()
            .when(selected, |row| row.bg(p::hover()))
            .hover(|style| style.bg(p::hover()))
            .on_hover(cx.listener(move |shell, hovering: &bool, _window, cx| {
                if *hovering {
                    if let Some(state) = shell.composer_popovers.get_mut(&tab_id) {
                        state.active_index = index;
                        cx.notify();
                    }
                }
            }))
            .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                if event.standard_click() {
                    cx.stop_propagation();
                    shell.activate_composer_popover_item(tab_id, click_item.clone(), window, cx);
                }
            }));
        match item {
            ComposerPopoverItem::SettingCategory {
                label,
                value,
                icon: icon_name,
                ..
            } => row
                .child(icon(icon_name, 14.0, p::muted()))
                .child(div().flex_1().child(label))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(p::muted())
                        .child(value),
                )
                .child(icon("chevron-right", 14.0, p::muted()))
                .into_any_element(),
            ComposerPopoverItem::RuntimeOption(executor) => {
                let active = profile
                    .as_ref()
                    .is_some_and(|profile| profile.executor == executor);
                row.child(icon("settings", 14.0, p::muted()))
                    .child(
                        div()
                            .flex_1()
                            .child(runtime_options::runtime_label(executor)),
                    )
                    .when(active, |row| row.child(icon("check", 14.0, p::text())))
                    .into_any_element()
            }
            ComposerPopoverItem::ModelOption(model) => {
                let active = profile.as_ref().is_some_and(|profile| {
                    profile.executor == model.executor
                        && profile.model.as_deref() == Some(model.value.as_str())
                });
                let executor = model.executor.to_string();
                let logo = agent_logo(Some(&executor), 14.0, p::muted())
                    .expect("every typed runtime has a brand mark");
                row.child(logo)
                    .child(div().min_w_0().truncate().child(model.label))
                    .when_some(model.description, |row, description| {
                        row.child(
                            div()
                                .ml_auto()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(p::muted())
                                .child(description),
                        )
                    })
                    .when(active, |row| row.child(icon("check", 14.0, p::text())))
                    .into_any_element()
            }
            ComposerPopoverItem::ReasoningOption(effort) => {
                let active = profile
                    .as_ref()
                    .and_then(|profile| profile.reasoning_effort.as_ref())
                    == Some(&effort);
                row.child(icon("asterisk", 14.0, p::muted()))
                    .child(
                        div()
                            .flex_1()
                            .child(runtime_options::reasoning_label(Some(&effort))),
                    )
                    .when(active, |row| row.child(icon("check", 14.0, p::text())))
                    .into_any_element()
            }
            ComposerPopoverItem::Category(view) => {
                let (label, icon_name) = match view {
                    ComposerPopoverView::Skills => (self.text(T::HomeSkills), "book-open"),
                    ComposerPopoverView::Files => ("Files & Folders", "folder"),
                    ComposerPopoverView::Sessions => {
                        (self.text(T::CommandPaletteSessions), "messages-square")
                    }
                    ComposerPopoverView::Issues => (
                        if self.locale() == Locale::Ja {
                            "課題"
                        } else {
                            "Issues"
                        },
                        "layout-list",
                    ),
                    ComposerPopoverView::Categories
                    | ComposerPopoverView::Runtime
                    | ComposerPopoverView::Model
                    | ComposerPopoverView::Reasoning => unreachable!(),
                };
                row.child(icon(icon_name, 14.0, p::muted()))
                    .child(div().flex_1().child(label))
                    .child(icon("chevron-right", 14.0, p::muted()))
                    .into_any_element()
            }
            // Every row is one line tall so the list can be virtual; the
            // description follows the name, as a model's does.
            ComposerPopoverItem::Skill(skill) => row
                .child(icon("book-open", 14.0, p::muted()))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_baseline()
                        .gap(px(6.0))
                        .overflow_hidden()
                        .child(div().flex_none().max_w_full().truncate().child(skill.name))
                        .when(!skill.description.is_empty(), |line| {
                            line.child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(11.0))
                                    .text_color(p::muted())
                                    .child(skill.description),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(10.0))
                        .text_color(p::muted())
                        .child(skill_source_label(&skill.source)),
                )
                .into_any_element(),
            ComposerPopoverItem::Session(task) => {
                let short_id: String = task.id.to_string().chars().take(8).collect();
                let label = if task.title.is_empty() {
                    "Task".to_string()
                } else {
                    task.title.clone()
                };
                row.child(icon("messages-square", 14.0, p::muted()))
                    .child(div().min_w_0().flex_1().truncate().child(label))
                    .child(
                        div()
                            .flex_none()
                            .font_family(p::MONO_FONT)
                            .text_size(px(10.0))
                            .text_color(p::muted())
                            .child(short_id),
                    )
                    .into_any_element()
            }
            ComposerPopoverItem::File(file) => {
                let (directory, name) = split_composer_file_path(&file.path);
                row.child(icon(
                    if file.is_file { "file-text" } else { "folder" },
                    14.0,
                    p::muted(),
                ))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .truncate()
                        .when(!directory.is_empty(), |path| {
                            path.child(div().flex_none().text_color(p::muted()).child(directory))
                        })
                        .child(div().min_w_0().truncate().child(name)),
                )
                .into_any_element()
            }
            ComposerPopoverItem::Issue(issue) => self.issue_mention_row(row, &issue),
        }
    }

    pub(super) fn execution_options_tray(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<(AnyElement, Option<AnyElement>)> {
        if let Some(progress) = self.plan_progress(tab_id, cx) {
            return Some((
                div()
                    .absolute()
                    .left(px(2.0))
                    .right(px(2.0))
                    .top_0()
                    .h(px(58.0))
                    .flex()
                    .justify_end()
                    .items_center()
                    .rounded_t(px(16.0))
                    .bg(p::composer_tray_bg())
                    .px(px(8.0))
                    .pb(px(16.0))
                    .when_some(self.plan_environment(tab_id, cx), |tray, environment| {
                        tray.child(environment).child(div().flex_1())
                    })
                    .child(progress)
                    .into_any_element(),
                None,
            ));
        }
        let tray_kind = self.execution_tray(tab_id, cx)?;
        let state = self.execution_options.get(&tab_id)?.clone();
        let project_chip = self
            .composer_picks_project(tab_id)
            .then(|| self.execution_project_chip(tab_id, state.project_id, cx));
        let popover = self.execution_popover(tab_id, &state, cx);
        if tray_kind == ExecutionTrayKind::Initialize {
            let initialize_shell = cx.weak_entity();
            let label = if state.loading {
                self.text(T::ComposerInitializingGit)
            } else {
                self.text(T::ComposerInitializeGit)
            };
            return Some((
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(42.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .px(px(12.0))
                    .py(px(5.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when_some(project_chip, |row, chip| row.child(chip))
                            .child(
                                self.laid_out_for(
                                    vec![format!("composer-git-init:{tab_id}")],
                                    div()
                                        .id(SharedString::from(format!(
                                            "composer-git-init-{tab_id}"
                                        )))
                                        .track_focus(&self.header_focus_handle(
                                            format!("composer-git-init:{tab_id}"),
                                            cx,
                                        ))
                                        .focus_visible(|style| {
                                            p::focus_ring_style(style).bg(p::hover())
                                        })
                                        .text_size(px(13.0))
                                        .text_color(p::muted())
                                        .when(!state.loading, |button| {
                                            button
                                                .cursor_pointer()
                                                .hover(|style| style.text_color(p::text()))
                                        })
                                        .when(state.loading, |button| {
                                            button.opacity(0.5).cursor_not_allowed()
                                        })
                                        .on_click(move |_, _, cx| {
                                            let _ = initialize_shell.update(cx, |shell, cx| {
                                                shell.initialize_composer_repository(tab_id, cx)
                                            });
                                        })
                                        .child(label),
                                ),
                            ),
                    )
                    .when_some(state.error, |tray, error| {
                        tray.child(
                            div()
                                .text_size(px(13.0))
                                .text_color(p::deleted())
                                .child(error),
                        )
                    })
                    .into_any_element(),
                popover,
            ));
        }

        let shell = cx.weak_entity();
        let branch_shell = shell.clone();
        let mode_shell = shell.clone();
        let branches = tray_kind == ExecutionTrayKind::Branches;
        let location_chip = branches.then(|| self.location_chip(tab_id, cx)).flatten();
        // A remote host keeps no files here: no branch, no worktree.
        let git_chips = branches
            && crate::remote_hosts::shows_git_chips(
                self.cloud_submission_location(tab_id, cx)
                    .unwrap_or_default(),
            );
        let branch_label = state.base_branch.clone().unwrap_or_else(|| "main".into());
        let mode_label = if state.use_worktree {
            self.text(T::EnvironmentWorktreeLabel)
        } else {
            self.text(T::EnvironmentLocalLabel)
        };

        Some((
            div()
                .absolute()
                .left(px(2.0))
                .right(px(2.0))
                .top(px(0.0))
                .h(px(58.0))
                .flex()
                .items_center()
                .gap(px(2.0))
                .rounded_t(px(16.0))
                .bg(p::composer_tray_bg())
                .px(px(8.0))
                .pb(px(16.0))
                .when_some(project_chip, |tray, chip| tray.child(chip))
                .when_some(location_chip, |tray, chip| tray.child(chip))
                .when(git_chips, |tray| {
                    tray.child(
                        self.laid_out_for(
                            vec![format!("composer.execution-branch:{tab_id}")],
                            div()
                                .id(SharedString::from(format!(
                                    "execution-branch-trigger-{tab_id}"
                                )))
                                .min_w_0()
                                .max_w(px(240.0))
                                .h(px(30.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(8.0))
                                .rounded_full()
                                .text_size(px(13.0))
                                .cursor_pointer()
                                .hover(|style| style.bg(p::primary_alpha(0.06)))
                                .on_click(move |event: &ClickEvent, window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        let _ = branch_shell.update(cx, |shell, cx| {
                                            shell.open_execution_menu(
                                                tab_id,
                                                ExecutionMenuView::Branch,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .child(icon("git-branch", 14.0, p::muted()))
                                .child(div().min_w_0().truncate().child(branch_label)),
                        ),
                    )
                })
                .when(git_chips, |tray| {
                    tray.child(
                        self.laid_out_for(
                            vec![format!("composer.execution-mode:{tab_id}")],
                            div()
                                .id(SharedString::from(format!(
                                    "execution-mode-trigger-{tab_id}"
                                )))
                                .h(px(30.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .px(px(8.0))
                                .rounded_full()
                                .text_size(px(13.0))
                                .cursor_pointer()
                                .hover(|style| style.bg(p::primary_alpha(0.06)))
                                .on_click(move |event: &ClickEvent, window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        let _ = mode_shell.update(cx, |shell, cx| {
                                            shell.open_execution_menu(
                                                tab_id,
                                                ExecutionMenuView::Mode,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .child(icon(
                                    if state.use_worktree {
                                        "git-fork"
                                    } else {
                                        "folder"
                                    },
                                    16.0,
                                    p::muted(),
                                ))
                                .child(mode_label),
                        ),
                    )
                })
                .into_any_element(),
            popover,
        ))
    }

    /// The tray's project choice on a surface without a project heading.
    fn execution_project_chip(
        &self,
        tab_id: TabId,
        project_id: Option<backend_protocol::ProjectId>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (glyph, label) = project_id
            .and_then(|id| {
                self.sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id == id)
            })
            .map(|project| project_choice_label(project, self.locale()))
            .unwrap_or(("folder", String::new()));
        let open = self
            .execution_menu
            .is_some_and(|menu| menu.tab_id == tab_id && menu.view == ExecutionMenuView::Project);
        self.laid_out_for(
            vec![format!("composer.execution-project:{tab_id}")],
            div()
                .id(SharedString::from(format!(
                    "execution-project-trigger-{tab_id}"
                )))
                .min_w_0()
                .max_w(px(200.0))
                .h(px(30.0))
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .rounded_full()
                .text_size(px(13.0))
                .cursor_pointer()
                .when(open, |chip| chip.bg(p::primary_alpha(0.06)))
                .hover(|style| style.bg(p::primary_alpha(0.06)))
                .on_click(
                    cx.surface_listener(move |shell, event: &ClickEvent, window, cx| {
                        if event.standard_click() {
                            cx.stop_propagation();
                            shell.open_execution_menu(
                                tab_id,
                                ExecutionMenuView::Project,
                                window,
                                cx,
                            );
                        }
                    }),
                )
                .child(icon(glyph, 16.0, p::muted()))
                .child(div().min_w_0().truncate().child(label))
                .child(icon("chevron-down", 12.0, p::muted())),
        )
    }

    /// The open new-session picker (project, location, branch, or mode).
    fn execution_popover(
        &self,
        tab_id: TabId,
        state: &ExecutionOptionsState,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shell = cx.weak_entity();
        self.surfaces.render(
            format!("execution-{tab_id}"),
            self.execution_menu.filter(|menu| menu.tab_id == tab_id),
            POPUP_DURATION,
            |menu| match menu.view {
                ExecutionMenuView::Project => {
                    let search = self
                        .branch_search_inputs
                        .get(&tab_id)
                        .expect("execution picker owns search")
                        .clone();
                    let rows = self
                        .filtered_project_choices(tab_id, cx)
                        .into_iter()
                        .enumerate()
                        .filter_map(|(index, project_id)| {
                            let project = self
                                .sessions
                                .read(cx)
                                .backend_projects()
                                .iter()
                                .find(|project| project.id == project_id)?;
                            let (glyph, label) = project_choice_label(project, self.locale());
                            let active = state.project_id == Some(project_id);
                            let selected = index == menu.active_index;
                            let hover_shell = shell.clone();
                            let click_shell = shell.clone();
                            Some(
                                self.laid_out_for(
                                    vec![format!("execution.choice:{index}")],
                                    div()
                                        .id(SharedString::from(format!(
                                            "execution-project-{tab_id}-{index}"
                                        )))
                                        .h(px(31.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .px(px(8.0))
                                        .rounded(px(5.0))
                                        .text_size(px(13.0))
                                        .cursor_pointer()
                                        .when(selected, |row| row.bg(p::hover()))
                                        .hover(|style| style.bg(p::hover()))
                                        .on_hover(move |hovering, _window, cx| {
                                            if *hovering {
                                                let _ = hover_shell.update(cx, |shell, cx| {
                                                    if let Some(menu) =
                                                        shell.execution_menu.as_mut()
                                                    {
                                                        if menu.tab_id == tab_id
                                                            && menu.view
                                                                == ExecutionMenuView::Project
                                                        {
                                                            menu.active_index = index;
                                                            cx.notify();
                                                        }
                                                    }
                                                });
                                            }
                                        })
                                        .on_click(move |event: &ClickEvent, window, cx| {
                                            if event.standard_click() {
                                                cx.stop_propagation();
                                                let _ = click_shell.update(cx, |shell, cx| {
                                                    shell.retarget_new_session_card(
                                                        tab_id, project_id, window, cx,
                                                    );
                                                });
                                            }
                                        })
                                        .child(icon(glyph, 16.0, p::muted()))
                                        .child(div().min_w_0().flex_1().truncate().child(label))
                                        .when(active, |row| {
                                            row.child(icon("check", 16.0, p::text()))
                                        }),
                                ),
                            )
                        })
                        .collect::<Vec<_>>();
                    div()
                        .absolute()
                        .left(px(8.0))
                        .bottom(relative(1.0))
                        .mb(px(4.0))
                        .w(px(256.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .p(px(4.0))
                        .child(
                            search_header(&search, cx)
                                .h(px(32.0))
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .px(px(8.0))
                                .child(icon("search", 16.0, p::muted()))
                                .child(div().min_w_0().flex_1().child(search)),
                        )
                        .child(div().h(px(1.0)).my(px(4.0)).bg(p::card_border()))
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "execution-project-list-{tab_id}"
                                )))
                                .max_h(px(320.0))
                                .overflow_y_scroll()
                                .when(rows.is_empty(), |list| {
                                    list.child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(8.0))
                                            .text_size(px(13.0))
                                            .text_color(p::muted())
                                            .child(self.text(T::ExecutionPickerEmpty)),
                                    )
                                })
                                .children(rows),
                        )
                        .popup_motion(PopupSide::Top)
                }
                ExecutionMenuView::Branch => {
                    let branches = self.filtered_execution_branches(tab_id);
                    let search = self
                        .branch_search_inputs
                        .get(&tab_id)
                        .expect("execution options always own a branch search input")
                        .clone();
                    let current_base = state.base_branch.clone();
                    let rows = branches
                        .into_iter()
                        .enumerate()
                        .map(|(index, branch)| {
                            let selected = index == menu.active_index;
                            let is_base = current_base.as_deref() == Some(branch.name.as_str());
                            let branch_name = branch.name.clone();
                            let hover_shell = shell.clone();
                            let click_shell = shell.clone();
                            self.laid_out_for(
                                vec![format!("execution.choice:{index}")],
                                div()
                                    .id(SharedString::from(format!(
                                        "execution-branch-{tab_id}-{index}"
                                    )))
                                    .min_h(px(30.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .px(px(8.0))
                                    .rounded(px(5.0))
                                    .text_size(px(13.0))
                                    .cursor_pointer()
                                    .when(selected, |row| row.bg(p::hover()))
                                    .hover(|style| style.bg(p::hover()))
                                    .on_hover(move |hovering, _window, cx| {
                                        if *hovering {
                                            let _ = hover_shell.update(cx, |shell, cx| {
                                                if let Some(menu) = shell.execution_menu.as_mut() {
                                                    if menu.tab_id == tab_id
                                                        && menu.view == ExecutionMenuView::Branch
                                                    {
                                                        menu.active_index = index;
                                                        cx.notify();
                                                    }
                                                }
                                            });
                                        }
                                    })
                                    .on_click(move |event: &ClickEvent, window, cx| {
                                        if event.standard_click() {
                                            cx.stop_propagation();
                                            let close_shell = click_shell.clone();
                                            let _ = click_shell.update(cx, |shell, cx| {
                                                if let Some(state) =
                                                    shell.execution_options.get_mut(&tab_id)
                                                {
                                                    state.base_branch = Some(branch_name.clone());
                                                }
                                                window.defer(cx, move |window, cx| {
                                                    let _ = close_shell.update(cx, |shell, cx| {
                                                        shell.execution_menu = None;
                                                        if let Some(composer) =
                                                            shell.composers.get(&tab_id)
                                                        {
                                                            composer
                                                                .read(cx)
                                                                .focus_handle()
                                                                .focus(window, cx);
                                                        }
                                                        cx.notify();
                                                    });
                                                });
                                            });
                                        }
                                    })
                                    .child(icon("git-branch", 16.0, p::muted()))
                                    .child(div().min_w_0().flex_1().truncate().child(branch.name))
                                    .when(branch.is_current, |row| {
                                        row.child(
                                            div()
                                                .rounded(px(3.0))
                                                .bg(p::hover())
                                                .px(px(4.0))
                                                .text_size(px(10.0))
                                                .text_color(p::muted())
                                                .child(self.text(T::ReleaseNotesCurrentBadge)),
                                        )
                                    })
                                    .when(is_base, |row| row.child(icon("check", 16.0, p::text()))),
                            )
                        })
                        .collect::<Vec<_>>();
                    let empty = if state.loading {
                        self.text(T::BranchSelectorLoading)
                    } else {
                        self.text(T::BranchSelectorEmpty)
                    };
                    div()
                        .absolute()
                        .left(px(8.0))
                        .bottom(relative(1.0))
                        .mb(px(4.0))
                        .w(px(256.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .p(px(4.0))
                        .child(
                            self.laid_out_for(
                                vec!["execution.search".into()],
                                input_chrome(&search, cx)
                                    .h(px(32.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .px(px(8.0))
                                    .rounded(px(5.0))
                                    .border_1()
                                    .border_color(p::card_border())
                                    .child(icon("search", 16.0, p::muted()))
                                    .child(div().min_w_0().flex_1().child(search)),
                            ),
                        )
                        .child(
                            div()
                                .mx(px(4.0))
                                .my(px(4.0))
                                .h(px(1.0))
                                .bg(p::card_border()),
                        )
                        .child(
                            self.laid_out_for(
                                vec![format!("composer.execution-picker:{tab_id}")],
                                div()
                                    .id(SharedString::from(format!(
                                        "execution-branch-list-{tab_id}"
                                    )))
                                    .max_h(px(320.0))
                                    .overflow_y_scroll()
                                    .when(rows.is_empty(), |list| {
                                        list.child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(8.0))
                                                .text_center()
                                                .text_size(px(13.0))
                                                .text_color(p::muted())
                                                .child(empty),
                                        )
                                    })
                                    .children(rows),
                            ),
                        )
                        .popup_motion(PopupSide::Top)
                }
                ExecutionMenuView::Location => {
                    let search = self
                        .branch_search_inputs
                        .get(&tab_id)
                        .expect("execution picker owns search")
                        .clone();
                    let rows = self.location_menu_rows(tab_id, menu.active_index, cx);
                    let manage_hosts = self.location_menu_manage_row(cx);
                    div()
                        .absolute()
                        .left(px(8.0))
                        .bottom(relative(1.0))
                        .mb(px(4.0))
                        .w(px(300.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .p(px(4.0))
                        .child(
                            search_header(&search, cx)
                                .h(px(32.0))
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .px(px(8.0))
                                .child(icon("search", 16.0, p::muted()))
                                .child(div().min_w_0().flex_1().child(search)),
                        )
                        .child(div().h(px(1.0)).my(px(4.0)).bg(p::card_border()))
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "execution-location-list-{tab_id}"
                                )))
                                .max_h(px(320.0))
                                .overflow_y_scroll()
                                .when(rows.is_empty(), |list| {
                                    list.child(
                                        div()
                                            .px(px(8.0))
                                            .py(px(8.0))
                                            .text_size(px(13.0))
                                            .text_color(p::muted())
                                            .child(self.text(T::ExecutionPickerEmpty)),
                                    )
                                })
                                .children(rows),
                        )
                        .when_some(manage_hosts, |menu, row| {
                            menu.child(div().h(px(1.0)).my(px(4.0)).bg(p::card_border()))
                                .child(row)
                        })
                        .popup_motion(PopupSide::Top)
                }
                ExecutionMenuView::Mode => {
                    let search = self
                        .branch_search_inputs
                        .get(&tab_id)
                        .expect("execution picker owns search")
                        .clone();
                    let rows = self
                        .filtered_execution_modes(tab_id)
                        .into_iter()
                        .enumerate()
                        .map(|(index, (use_worktree, label))| {
                            let active = state.use_worktree == use_worktree;
                            let selected = index == menu.active_index;
                            let hover_shell = shell.clone();
                            let click_shell = shell.clone();
                            self.laid_out_for(
                                vec![format!("execution.choice:{index}")],
                                div()
                                    .id(SharedString::from(format!(
                                        "execution-mode-{tab_id}-{index}"
                                    )))
                                    .h(px(31.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .px(px(8.0))
                                    .rounded(px(5.0))
                                    .text_size(px(13.0))
                                    .cursor_pointer()
                                    .when(selected, |row| row.bg(p::hover()))
                                    .hover(|style| style.bg(p::hover()))
                                    .on_hover(move |hovering, _window, cx| {
                                        if *hovering {
                                            let _ = hover_shell.update(cx, |shell, cx| {
                                                if let Some(menu) = shell.execution_menu.as_mut() {
                                                    if menu.tab_id == tab_id
                                                        && menu.view == ExecutionMenuView::Mode
                                                    {
                                                        menu.active_index = index;
                                                        cx.notify();
                                                    }
                                                }
                                            });
                                        }
                                    })
                                    .on_click(move |event: &ClickEvent, window, cx| {
                                        if event.standard_click() {
                                            cx.stop_propagation();
                                            let close_shell = click_shell.clone();
                                            let _ = click_shell.update(cx, |shell, cx| {
                                                if let Some(state) =
                                                    shell.execution_options.get_mut(&tab_id)
                                                {
                                                    state.use_worktree = use_worktree;
                                                }
                                                window.defer(cx, move |window, cx| {
                                                    let _ = close_shell.update(cx, |shell, cx| {
                                                        shell.execution_menu = None;
                                                        if let Some(composer) =
                                                            shell.composers.get(&tab_id)
                                                        {
                                                            composer
                                                                .read(cx)
                                                                .focus_handle()
                                                                .focus(window, cx);
                                                        }
                                                        cx.notify();
                                                    });
                                                });
                                            });
                                        }
                                    })
                                    .child(icon(
                                        if use_worktree { "git-fork" } else { "folder" },
                                        16.0,
                                        p::muted(),
                                    ))
                                    .child(div().flex_1().child(label))
                                    .when(active, |row| row.child(icon("check", 16.0, p::text()))),
                            )
                        })
                        .collect::<Vec<_>>();
                    div()
                        .absolute()
                        .left(px(if self.composer_picks_project(tab_id) {
                            8.0
                        } else {
                            150.0
                        }))
                        .bottom(relative(1.0))
                        .mb(px(4.0))
                        .w(px(256.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(p::card_border())
                        .bg(p::card_bg())
                        .p(px(4.0))
                        .child(
                            self.laid_out_for(
                                vec!["execution.search".into()],
                                search_header(&search, cx)
                                    .h(px(32.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .px(px(8.0))
                                    .child(icon("search", 16.0, p::muted()))
                                    .child(div().min_w_0().flex_1().child(search)),
                            ),
                        )
                        .child(div().h(px(1.0)).my(px(4.0)).bg(p::card_border()))
                        .child(
                            self.laid_out_for(
                                vec![format!("composer.execution-picker:{tab_id}")],
                                div()
                                    .id(SharedString::from(format!("execution-mode-list-{tab_id}")))
                                    .max_h(px(320.0))
                                    .overflow_y_scroll()
                                    .when(rows.is_empty(), |list| {
                                        list.child(
                                            div()
                                                .px(px(8.0))
                                                .py(px(8.0))
                                                .text_size(px(13.0))
                                                .text_color(p::muted())
                                                .child(self.text(T::ExecutionPickerEmpty)),
                                        )
                                    })
                                    .children(rows),
                            ),
                        )
                        .popup_motion(PopupSide::Top)
                }
            },
        )
    }

    pub(super) fn prompt_queue_indicator(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let item = self.prompt_queue_item_for_tab(tab_id)?.clone();
        let send_shell = cx.weak_entity();
        let remove_shell = send_shell.clone();
        let send_id = item.id;
        let remove_id = item.id;
        Some(
            div()
                .id(SharedString::from(format!("prompt-queue-{tab_id}")))
                .mb(px(8.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(p::card_border())
                .bg(p::primary_alpha(0.025))
                .child(
                    div()
                        .h(px(32.0))
                        .flex()
                        .items_center()
                        .px(px(12.0))
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child("1 item in queue"),
                )
                .child(
                    div()
                        .group("queued-prompt")
                        .min_h(px(34.0))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(12.0))
                        .py(px(6.0))
                        .border_t_1()
                        .border_color(p::card_border())
                        .text_size(px(12.0))
                        .hover(|style| style.bg(p::hover()))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_color(p::text())
                                .child(item.label),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "prompt-queue-send-now-{tab_id}"
                                )))
                                .opacity(0.0)
                                .group_hover("queued-prompt", |style| style.opacity(1.0))
                                .size(px(24.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .text_color(p::muted())
                                .hover(|style| style.bg(p::pressed()).text_color(p::text()))
                                .on_click(move |event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        let _ = send_shell.update(cx, |shell, cx| {
                                            shell.send_prompt_queue_item_now(tab_id, send_id, cx);
                                        });
                                    }
                                })
                                .child(icon("arrow-up", 14.0, p::muted())),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("prompt-queue-remove-{tab_id}")))
                                .opacity(0.0)
                                .group_hover("queued-prompt", |style| style.opacity(1.0))
                                .size(px(24.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .text_color(p::muted())
                                .hover(|style| style.bg(p::pressed()).text_color(p::text()))
                                .on_click(move |event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        cx.stop_propagation();
                                        let _ = remove_shell.update(cx, |shell, cx| {
                                            shell.remove_prompt_queue_item(tab_id, remove_id, cx);
                                        });
                                    }
                                })
                                .child(icon("x", 14.0, p::muted())),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn session_references_button(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let resolved = self
            .settings_state
            .feature_flags_panel
            .load
            .registry()
            .iter()
            .find(|flag| flag.key == "session_references_popover")
            .is_some_and(|flag| flag.enabled);
        if !self.feature_flag_enabled("session_references_popover", resolved) {
            return None;
        }
        let task_id = self.task_id_for_tab(tab_id)?;
        // A refresh keeps showing the last count: only a first load spins.
        let loading = matches!(
            self.sessions.read(cx).task_references().get(&task_id),
            None | Some(TaskReferencesState::Loading(None))
        );
        let count = self
            .relations_for_task(task_id, cx)
            .map_or(0, |rows| rows.len());
        let open = self.references_popover == Some(tab_id);
        let shell = cx.weak_entity();
        Some(
            div()
                .id(SharedString::from(format!("session-references-{tab_id}")))
                .h(px(36.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .bg(if open { p::hover() } else { p::card_bg() })
                .text_size(px(12.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(p::muted())
                .cursor_pointer()
                .hover(|style| style.bg(p::hover()).text_color(p::text()))
                .tooltip_text(
                    cx,
                    self.text(T::ReferencesOpen),
                    ui_core::MOTION.tooltip_delay,
                )
                .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                    cx.stop_propagation()
                })
                .on_click(move |event: &ClickEvent, _window, cx| {
                    if !event.standard_click() {
                        return;
                    }
                    cx.stop_propagation();
                    let _ = shell.update(cx, |shell, cx| {
                        let opening = shell.references_popover != Some(tab_id);
                        shell.composer_tools_menu = None;
                        shell.runtime_menu = None;
                        shell.execution_menu = None;
                        shell.references_popover = opening.then_some(tab_id);
                        if opening {
                            shell.api.request_task_references(task_id);
                        }
                        cx.notify();
                    });
                })
                .child(icon("link", 16.0, p::muted()))
                .child("Refs")
                .child(
                    div()
                        .min_w(px(20.0))
                        .h(px(18.0))
                        .px(px(5.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .bg(p::hover())
                        .text_size(px(10.0))
                        .when(loading, |badge| {
                            badge.child(crate::icons::spinner(12.0, p::muted()))
                        })
                        .when(!loading, |badge| badge.child(count.to_string())),
                )
                .into_any_element(),
        )
    }

    /// Every session and file the session is related to, once the references
    /// have loaded.
    fn relations_for_task(
        &self,
        task_id: TaskId,
        cx: &App,
    ) -> Option<Vec<crate::session_relations::SessionRelation>> {
        let refs = self
            .sessions
            .read(cx)
            .task_references()
            .get(&task_id)
            .and_then(TaskReferencesState::current)?;
        let tasks_by_id = self
            .sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .map(|task| (task.id, task))
            .collect();
        Some(crate::session_relations::session_relations(
            task_id,
            &refs.outgoing,
            &refs.incoming,
            &tasks_by_id,
            |task| self.session_activity(task, cx),
        ))
    }

    fn session_relation_row(
        &self,
        tab_id: TabId,
        relation: crate::session_relations::SessionRelation,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::session_relations::{DelegationState, RelationTarget, SessionRelationKind};

        let task = match &relation.target {
            RelationTarget::Task(task_id) => self.sessions.read(cx).backend_task(*task_id).cloned(),
            RelationTarget::Path { .. } => None,
        };
        let task = task.as_ref();
        let mark = match (&relation.target, task) {
            (_, Some(task)) => self.session_leading_marker(task, cx),
            (RelationTarget::Path { is_directory, .. }, None) => icon(
                if *is_directory { "folder" } else { "file-text" },
                14.0,
                p::muted(),
            )
            .into_any_element(),
            (RelationTarget::Task(_), None) => {
                icon("messages-square", 14.0, p::muted()).into_any_element()
            }
        };
        let label = self.text(match relation.relation {
            SessionRelationKind::DelegatedTo => T::RelationDelegatedTo,
            SessionRelationKind::DelegatedFrom => T::RelationDelegatedFrom,
            SessionRelationKind::ContinuedFrom => T::RelationContinuedFrom,
            SessionRelationKind::ContinuedIn => T::RelationContinuedIn,
            SessionRelationKind::Uses => T::RelationUses,
            SessionRelationKind::ReferencedBy => T::RelationReferencedBy,
        });
        let state = match relation.state {
            Some(DelegationState::Running) => Some(self.session_activity_indicator(
                task.is_some_and(|task| self.session_activity(task, cx).needs_input()),
            )),
            Some(DelegationState::Done) => {
                Some(format!("· {}", self.text(T::DelegationDone)).into_any_element())
            }
            Some(DelegationState::Failed) => {
                Some(format!("· {}", self.text(T::DelegationFailed)).into_any_element())
            }
            None => None,
        };
        // A session on a remote host carries the host's name.
        let host = match &relation.target {
            RelationTarget::Task(task_id) => self.session_host_name(*task_id),
            RelationTarget::Path { .. } => None,
        };
        let short_id = match &relation.target {
            RelationTarget::Task(task_id) => Some(
                crate::session_relations::short_task_id(*task_id)
                    .chars()
                    .take(4)
                    .collect::<String>(),
            ),
            RelationTarget::Path { .. } => None,
        };
        let run_id = self.selected_run_id_for_tab(tab_id, cx);
        let title = relation.title;
        let target = relation.target;
        let path_tooltip = match &target {
            RelationTarget::Path { path, .. } => Some(path.clone()),
            RelationTarget::Task(_) => None,
        };
        let outlined = match &target {
            RelationTarget::Path { path, .. } => self.edge_panel_file_is_open(path, run_id, cx),
            _ => false,
        };
        let row = div()
            .when(outlined, |row| row.border_1().border_color(p::blue()))
            .id(SharedString::from(format!(
                "session-relation-{tab_id}-{index}"
            )))
            .h(px(32.0))
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(8.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .hover(|style| style.bg(p::hover()))
            .child(
                div()
                    .w(px(16.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mark),
            )
            .when_some(short_id, |row, short_id| {
                row.child(
                    div()
                        .w(px(32.0))
                        .flex_none()
                        .font_family(p::MONO_FONT)
                        .text_size(px(11.0))
                        .text_color(p::muted())
                        .child(short_id),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .ellipsize()
                    .text_size(px(13.0))
                    .text_color(p::text())
                    .child(title.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(11.0))
                    .text_color(p::muted())
                    .child(label)
                    .when_some(host, |labels, host| labels.child(format!("· {host}")))
                    .children(state),
            );
        let shell = cx.weak_entity();
        let row = row.on_click(move |event: &ClickEvent, _window, cx| {
            if !event.standard_click() {
                return;
            }
            cx.stop_propagation();
            let _ = shell.update(cx, |shell, cx| {
                shell.references_popover = None;
                match &target {
                    RelationTarget::Path { path, .. } => {
                        shell.open_conversation_file_path(path.clone(), run_id, cx);
                    }
                    RelationTarget::Task(task_id) => {
                        shell.open_mentioned_session(*task_id, cx);
                    }
                }
            });
        });
        match path_tooltip {
            Some(path) => row
                .tooltip_text(cx, path, ui_core::MOTION.tooltip_delay)
                .into_any_element(),
            None => row.into_any_element(),
        }
    }

    pub(super) fn session_references_popover(
        &self,
        tab_id: TabId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let resolved = self
            .settings_state
            .feature_flags_panel
            .load
            .registry()
            .iter()
            .find(|flag| flag.key == "session_references_popover")
            .is_some_and(|flag| flag.enabled);
        if !self.feature_flag_enabled("session_references_popover", resolved) {
            return None;
        }
        let task_id = self.task_id_for_tab(tab_id)?;
        self.surfaces.render(
            format!("references-{tab_id}"),
            (self.references_popover == Some(tab_id)).then_some(()),
            POPUP_DURATION,
            |()| {
                let relations = self.relations_for_task(task_id, cx);
                let total = relations.as_ref().map_or(0, Vec::len);
                let failed = matches!(
                    self.sessions.read(cx).task_references().get(&task_id),
                    Some(TaskReferencesState::Failed { .. })
                );
                let body = if failed {
                    vec![div()
                        .h(px(52.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(p::deleted())
                        .child(self.text(T::ReferencesLoadFailed))
                        .into_any_element()]
                } else if relations.is_none() {
                    vec![div()
                        .h(px(44.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(crate::icons::spinner(14.0, p::muted()))
                        .into_any_element()]
                } else if total == 0 {
                    vec![div()
                        .h(px(40.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(p::muted())
                        .child(self.text(T::ReferencesEmpty))
                        .into_any_element()]
                } else {
                    relations
                        .into_iter()
                        .flatten()
                        .enumerate()
                        .map(|(index, relation)| {
                            self.session_relation_row(tab_id, relation, index, cx)
                        })
                        .collect()
                };
                div()
                    .id(SharedString::from(format!(
                        "session-references-popover-{tab_id}"
                    )))
                    .absolute()
                    .left(px(16.0))
                    .bottom(px(58.0))
                    .w(px(360.0))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(p::card_border())
                    .bg(p::card_bg())
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_event, _window, cx| {
                        cx.stop_propagation()
                    })
                    .child(
                        div()
                            .h(px(38.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .px(px(12.0))
                            .border_b_1()
                            .border_color(p::card_border())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child(icon("link", 13.0, p::muted()))
                                    .child(self.text(T::References)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(p::muted())
                                    .child(total.to_string()),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "session-references-scroll-{tab_id}"
                            )))
                            .max_h(px(360.0))
                            .overflow_y_scroll()
                            .p(px(6.0))
                            .children(body),
                    )
                    .popup_motion(PopupSide::Top)
            },
        )
    }

    /// The one composer every surface uses. A session card passes the
    /// controls it adds beside the send button; a pane passes none.
    pub(super) fn composer_area(
        &self,
        tab_id: TabId,
        accessory: Option<AnyElement>,
        viewport_height: Option<f32>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Only one window should lay out the shared editor and its popovers.
        if self.focus_tab() == Some(tab_id) {
            return div().into_any_element();
        }
        let card = self.card_surface(tab_id).is_some();
        let dictating = self.dictation.flow.target == Some(tab_id);
        let voice_controls = self.dictation_controls(tab_id, cx);
        let voice_notice = self.dictation_notice(tab_id, cx);
        // The edge talks through its own button instead of the dictation mic.
        let voice_mic = (!self.is_edge())
            .then(|| self.dictation_microphone(tab_id, cx))
            .flatten();
        let shell = cx.weak_entity();
        let send_shell = shell.clone();
        let queue_shell = shell.clone();
        let plus_shell = shell.clone();
        let runtime_shell = shell.clone();
        let cancel_shell = shell;
        let composer = self
            .composers
            .get(&tab_id)
            .expect("every mounted session tab has a composer")
            .clone();
        let send_composer = composer.clone();
        let queue_composer = composer.clone();
        let (model, model_secondary) = self.runtime_pill_labels(tab_id, cx);
        let runtime_mark = self
            .remote_host_agent_for_tab(tab_id, cx)
            .map(crate::remote_hosts::agent_executor)
            .or_else(|| {
                self.profile_for_tab(tab_id, cx)
                    .map(|profile| profile.executor)
            })
            .and_then(|executor| agent_logo(Some(&executor.to_string()), 14.0, p::muted()));
        let image_previews = self.composer_image_previews(tab_id, cx);
        let popover = self.composer_popover(tab_id, cx);
        let tools_popover = self.composer_tools_popover(tab_id, cx);
        let runtime_popover = self.runtime_menu_popover(tab_id, cx);
        let references_button = self.session_references_button(tab_id, cx);
        let references_popover = self.session_references_popover(tab_id, cx);
        let (execution_tray, execution_popover) = self
            .execution_options_tray(tab_id, cx)
            .map_or((None, None), |(tray, popover)| (Some(tray), popover));
        let has_execution_tray = execution_tray.is_some();
        let (conflict_tray, conflict_menu) = self
            .session_conflict_tray(tab_id, cx)
            .map_or((None, None), |(tray, menu)| (Some(tray), menu));
        let conflict_menu_open = self.conflict_menu == Some(tab_id);
        let has_conflict_tray = conflict_tray.is_some();
        let handoff = self.capture_handoff(tab_id, cx);
        let approval_panel = self.approval_panel(tab_id, cx);
        let composer_question = self.composer_question(tab_id, card, viewport_height, cx);
        let session_queue = self.session_queue_list(tab_id, cx);
        let queue_indicator = self.prompt_queue_indicator(tab_id, cx);
        let sending = self.tab_is_sending(tab_id, cx);
        let stopping = self.tab_is_stopping(tab_id, cx);
        let destination_available = self.composer_destination_available(tab_id, cx);
        let runtime_enabled = self.runtime_picker_enabled(tab_id, cx);
        let input_for_state = composer.clone();
        let drop_placeholder = self.text(T::DropFilesPlaceholder);
        cx.defer(move |cx| {
            input_for_state.update(cx, |input, cx| {
                input.set_disabled(!destination_available, cx);
                input.set_drop_placeholder(drop_placeholder);
            })
        });
        // Housekeeping reclaims idle worktrees. The branch survives and the
        // next follow-up rebuilds the worktree from it, so the composer stays
        // open and only says what sending will do.
        let worktree_cleaned = self.tab_worktree_cleaned_up(tab_id, cx);
        let remote_notice = self.remote_turn_notice(tab_id, cx);
        // A remote host takes no image attachments; its files are not here.
        let attach_disabled = stopping || self.tab_on_remote_host(tab_id, cx);
        let composer_text = composer.read(cx).content().to_string();
        let composer_empty = self.attached_issues(tab_id).is_empty()
            && self
                .stored_draft(tab_id)
                .map(|draft| draft.is_empty_with_text(&composer_text))
                .unwrap_or_else(|| composer_text.trim().is_empty());
        // An empty new chat suggests the issues assigned to its accounts,
        // except while a suggestion popover stands where the rows would be.
        let issue_suggestions = (!card
            && self.task_id_for_tab(tab_id).is_none()
            && !sending
            && !self.composer_popovers.contains_key(&tab_id))
        .then(|| self.issue_suggestions(tab_id, cx))
        .flatten();
        let issue_chips = self.issue_chips(tab_id, cx);
        let prompt_error = self.session_ui.prompt_errors.get(&tab_id).cloned();
        let uploading = self.image_uploads.get(&tab_id).is_some_and(|items| {
            items.iter().any(|item| {
                matches!(
                    item.status,
                    ImageUploadStatus::Uploading | ImageUploadStatus::WaitingForRuns
                )
            })
        });
        let action = move |_event: &ClickEvent, _window: &mut Window, cx: &mut gpui::App| {
            if stopping || !destination_available {
                return;
            }
            if sending {
                let _ = cancel_shell.update(cx, |shell, cx| shell.cancel_tab_prompt(tab_id, cx));
            } else if !uploading && !composer_empty {
                let text = send_composer.read(cx).content().to_string();
                let _ =
                    send_shell.update(cx, |shell, cx| shell.submit_tab_composer(tab_id, text, cx));
            }
        };
        let queue_button_label = self.text(T::QueuePromptButtonLabel).to_string();
        let can_queue =
            sending && !stopping && !composer_empty && self.task_id_for_tab(tab_id).is_some();
        let queue_action = move |_event: &ClickEvent, _window: &mut Window, cx: &mut gpui::App| {
            if uploading {
                return;
            }
            let text = queue_composer.read(cx).content().to_string();
            let _ = queue_shell.update(cx, |shell, cx| shell.submit_tab_composer(tab_id, text, cx));
        };
        let action_disabled =
            stopping || (!sending && (uploading || composer_empty || !destination_available));
        let action_tooltip = if sending {
            self.text(T::StopButtonLabel).to_string()
        } else {
            secondary_shortcut("Enter")
        };

        div()
            .flex_none()
            .w_full()
            .when(card, |area| {
                area.px(px(12.0))
                    .pb(px(12.0))
                    .pt(px(if self.is_edge() { 4.0 } else { 0.0 }))
            })
            .when(!card, |area| {
                area.max_w(px(CONTENT_MAX_WIDTH)).mx_auto().py(px(16.0))
            })
            .child(self.cloud_result_notice(tab_id, cx))
            .children(handoff)
            .when_some(approval_panel, |area, approval| {
                // A card is short: long approvals scroll inside it.
                area.child(
                    div()
                        .id(SharedString::from(format!("composer-approvals-{tab_id}")))
                        .when(card, |panel| panel.max_h(px(250.0)).overflow_y_scroll())
                        .child(approval),
                )
            })
            .when_some(session_queue, |area, queue| area.child(queue))
            .when_some(queue_indicator, |area, queue| area.child(queue))
            .when_some(prompt_error, |area, error| {
                area.child(
                    div()
                        .mb(px(7.0))
                        .px(px(5.0))
                        .text_size(px(11.5))
                        .text_color(p::deleted())
                        .child(session_error_text(self.locale(), &error)),
                )
            })
            .children(issue_suggestions)
            .child(
                div()
                    .relative()
                    .w_full()
                    .pt(px(if card { 0.0 } else { 12.0 }))
                    .pb(px(if card { 0.0 } else { 16.0 }))
                    .when(has_execution_tray, |wrapper| wrapper.pt(px(42.0)))
                    // The tray tucks behind the card's upper rounded corners.
                    .when_some(execution_tray, |wrapper, tray| wrapper.child(tray))
                    // The conflict tray sits in flow (it grows when its file
                    // list opens); the card overlaps its tucked bottom edge.
                    .when_some(conflict_tray, |wrapper, tray| wrapper.child(tray))
                    .when(conflict_menu_open, |wrapper| {
                        wrapper.on_mouse_down_out(cx.listener(
                            move |shell, _event: &gpui::MouseDownEvent, _window, cx| {
                                if shell.conflict_menu == Some(tab_id) {
                                    shell.conflict_menu = None;
                                    cx.notify();
                                }
                            },
                        ))
                    })
                    // A pending question answers in the composer's place;
                    // the draft stays in the composer and returns after it.
                    .map(|wrapper| match composer_question {
                        Some(question) => wrapper.child(question),
                        None => wrapper.child(
                            input_chrome(&composer, cx)
                                .id(SharedString::from(format!("composer-card-{tab_id}")))
                                .when(has_conflict_tray, |card| card.mt(px(-16.0)))
                                .flex()
                                .flex_col()
                                .gap(px(if card { 6.0 } else { 12.0 }))
                                .p(px(if card { 10.0 } else { 16.0 }))
                                .rounded(px(16.0))
                                .bg(p::card_bg())
                                .border_1()
                                .border_color(p::card_border())
                                .when(!card, |composer_box| composer_box.shadow_sm())
                                // The original keeps the blue drop frame scoped to
                                // native OS files. Session-card drags are accepted
                                // without lighting the composer frame.
                                .drag_over::<ExternalPaths>(|style, _, _, _| {
                                    style.outline(gpui::Outline {
                                        color: p::primary_alpha(0.6).into(),
                                        width: px(2.0),
                                        offset: px(2.0),
                                    })
                                })
                                .on_drag_move(cx.surface_listener(
                                    move |shell,
                                          event: &gpui::DragMoveEvent<ExternalPaths>,
                                          _,
                                          cx| {
                                        if let Some(input) = shell.composers.get(&tab_id) {
                                            input.update(cx, |input, cx| {
                                                input.set_drop_hovered(
                                                    event.bounds.contains(&event.event.position),
                                                    cx,
                                                )
                                            });
                                        }
                                    },
                                ))
                                .drag_over::<SessionDrag>(|style, _drag, _window, _cx| style)
                                .on_drop(cx.surface_listener(
                                    move |shell, drag: &SessionDrag, window, cx| {
                                        if drag.data_type != SESSION_DRAG_DATA_TYPE {
                                            return;
                                        }
                                        let Some(payload) =
                                            parse_session_drag_payload(Some(&drag.wire_payload))
                                        else {
                                            return;
                                        };
                                        let Ok(task_id) = payload.task_id.parse() else {
                                            return;
                                        };
                                        if let Some(composer) = shell.composers.get(&tab_id) {
                                            composer.update(cx, |input, cx| {
                                                input.set_cursor_from_point(drag.position, cx)
                                            });
                                        }
                                        shell.attach_session_to_composer(
                                            tab_id,
                                            task_id,
                                            payload.branch,
                                            payload.title,
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                                .drag_over::<FileTreeDrag>(|style, _drag, _window, _cx| style)
                                .on_drop(cx.surface_listener(
                                    move |shell, drag: &FileTreeDrag, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(composer) = shell.composers.get(&tab_id) {
                                            composer.update(cx, |input, cx| {
                                                input.set_cursor_from_point(
                                                    window.mouse_position(),
                                                    cx,
                                                )
                                            });
                                        }
                                        for (path, directory) in &drag.entries {
                                            shell.attach_file_to_composer(
                                                tab_id,
                                                path.clone(),
                                                !directory,
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                ))
                                .on_drop(cx.surface_listener(
                                    move |shell, paths: &ExternalPaths, _window, cx| {
                                        cx.stop_propagation();
                                        shell.queue_image_paths(tab_id, paths.paths().to_vec(), cx);
                                    },
                                ))
                                .when_some(remote_notice, |composer_box, notice| {
                                    composer_box.child(notice)
                                })
                                .when(worktree_cleaned, |composer_box| {
                                    composer_box.child(
                                        div()
                                            .mt(px(-4.0))
                                            .mb(px(8.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .px(px(10.0))
                                            .py(px(8.0))
                                            .rounded(px(8.0))
                                            .bg(p::hover())
                                            .text_size(px(12.0))
                                            .text_color(p::muted())
                                            .child(icon("circle-slash", 14.0, p::muted()))
                                            .child(self.text(T::SessionWorktreeCleanedNotice)),
                                    )
                                })
                                .when_some(issue_chips, |composer_box, chips| {
                                    composer_box.child(div().mt(px(-4.0)).child(chips))
                                })
                                .when(!image_previews.is_empty(), |composer_box| {
                                    composer_box.child(
                                        div()
                                            .mt(px(-4.0))
                                            .mb(px(8.0))
                                            .flex()
                                            .flex_wrap()
                                            .gap(px(8.0))
                                            .children(image_previews),
                                    )
                                })
                                .child(
                                    self.laid_out_for(
                                        vec![format!("composer.input:{tab_id}")],
                                        div()
                                            .id(SharedString::from(format!(
                                                "composer-drop-ring-{tab_id}"
                                            )))
                                            .min_h(px(24.0))
                                            .text_size(px(CONVERSATION_BODY_FONT_SIZE))
                                            .child(AnyView::from(composer)),
                                    ),
                                )
                                .when_some(voice_notice, |card, notice| card.child(notice))
                                .when_some(voice_controls, |card, controls| card.child(controls))
                                .when(!dictating, |card| {
                                    card.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            self.laid_out_for(
                                                vec![format!("composer.tools:{tab_id}")],
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "composer-tools-{tab_id}"
                                                    )))
                                                    .size(px(36.0))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .rounded_full()
                                                    .text_color(p::muted())
                                                    .cursor_pointer()
                                                    .hover(|style| {
                                                        style.bg(p::hover()).text_color(p::text())
                                                    })
                                                    .on_click(
                                                        move |event: &ClickEvent, _window, cx| {
                                                            if event.standard_click()
                                                                && !attach_disabled
                                                            {
                                                                cx.stop_propagation();
                                                                let _ = plus_shell.update(
                                                                    cx,
                                                                    |shell, cx| {
                                                                        shell
                                                                            .composer_popovers
                                                                            .remove(&tab_id);
                                                                        shell.runtime_menu = None;
                                                                        shell.execution_menu = None;
                                                                        shell.references_popover =
                                                                            None;
                                                                        shell.composer_tools_menu =
                                                                            (shell
                                                                                .composer_tools_menu
                                                                                != Some(tab_id))
                                                                            .then_some(tab_id);
                                                                        cx.notify();
                                                                    },
                                                                );
                                                            }
                                                        },
                                                    )
                                                    .when(attach_disabled, |button| {
                                                        button.opacity(0.45).cursor_not_allowed()
                                                    })
                                                    .tooltip_text(
                                                        cx,
                                                        self.text(T::AddContextButtonAria),
                                                        ui_core::MOTION.tooltip_dense_delay,
                                                    )
                                                    .child(icon("plus", 16.0, p::muted())),
                                            ),
                                        )
                                        .child(div().h(px(16.0)).w(px(1.0)).bg(p::card_border()))
                                        .child(
                                            self.laid_out_for(
                                                vec![format!("composer.runtime:{tab_id}")],
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "runtime-selector-{tab_id}"
                                                    )))
                                                    .h(px(36.0))
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(6.0))
                                                    .px(px(8.0))
                                                    .rounded(px(4.0))
                                                    .text_size(px(12.0))
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(p::muted())
                                                    .cursor_pointer()
                                                    .hover(|style| {
                                                        style.bg(p::hover()).text_color(p::text())
                                                    })
                                                    .on_click(
                                                        move |event: &ClickEvent, _window, cx| {
                                                            if event.standard_click()
                                                                && runtime_enabled
                                                            {
                                                                cx.stop_propagation();
                                                                let _ = runtime_shell.update(
                                                                    cx,
                                                                    |shell, cx| {
                                                                        shell.toggle_runtime_menu(
                                                                            tab_id, cx,
                                                                        );
                                                                    },
                                                                );
                                                            }
                                                        },
                                                    )
                                                    .when(!runtime_enabled, |pill| {
                                                        pill.opacity(0.45).cursor_not_allowed()
                                                    })
                                                    .when_some(runtime_mark, |pill, mark| {
                                                        pill.child(mark)
                                                    })
                                                    .child(model)
                                                    .when_some(
                                                        model_secondary,
                                                        |pill, secondary| {
                                                            pill.child(
                                                                div()
                                                                    .text_color(p::muted())
                                                                    .child("·"),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_color(p::muted())
                                                                    .child(secondary),
                                                            )
                                                        },
                                                    )
                                                    .child(icon("chevron-down", 12.0, p::muted())),
                                            ),
                                        )
                                        .when_some(references_button, |toolbar, button| {
                                            toolbar.child(button)
                                        })
                                        .child(div().flex_1())
                                        .when(!self.is_edge() && self.edge_platform.is_some(), |bar| bar.child(self.camera_button(tab_id, false, cx)))
                                        .when_some(voice_mic, |bar, mic| bar.child(mic))
                                        .when_some(accessory, |bar, accessory| bar.child(accessory))
                                        .when(can_queue, |toolbar| {
                                            toolbar.child(
                                                crate::input_chrome::composer_action(
                                                    SharedString::from(format!(
                                                        "queue-message-{tab_id}"
                                                    )),
                                                    !uploading,
                                                )
                                                .bg(p::send_bg())
                                                .on_click(queue_action)
                                                .tooltip_text(
                                                    cx,
                                                    format!(
                                                        "{queue_button_label} {}",
                                                        secondary_shortcut("Enter")
                                                    ),
                                                    ui_core::MOTION.tooltip_dense_delay,
                                                )
                                                .child(icon("list-plus", 15.0, p::send_mark())),
                                            )
                                        })
                                        .child(
                                            self.laid_out_for(
                                                vec![
                                                    format!("composer.submit:{tab_id}"),
                                                    format!("composer.stop:{tab_id}"),
                                                ],
                                                crate::input_chrome::composer_action(
                                                    SharedString::from(format!(
                                                        "send-message-{tab_id}"
                                                    )),
                                                    !action_disabled,
                                                )
                                                .bg(if sending {
                                                    p::primary_alpha(0.1)
                                                } else {
                                                    p::send_bg()
                                                })
                                                .on_click(action)
                                                .tooltip_text(
                                                    cx,
                                                    action_tooltip,
                                                    ui_core::MOTION.tooltip_dense_delay,
                                                )
                                                .when(!sending, |button| {
                                                    button.child(icon(
                                                        "arrow-up",
                                                        15.0,
                                                        p::send_mark(),
                                                    ))
                                                })
                                                .when(sending && !stopping, |button| {
                                                    button.child(icon("square", 15.0, p::blue()))
                                                })
                                                .when(stopping, |button| {
                                                    button.child(crate::icons::spinner(
                                                        14.0,
                                                        p::blue(),
                                                    ))
                                                }),
                                            ),
                                        ),
                                )
                                }),
                        ),
                    })
                    .when_some(popover, |composer_wrapper, popover| {
                        composer_wrapper.child(popover)
                    })
                    .when_some(tools_popover, |composer_wrapper, tools_popover| {
                        composer_wrapper.child(tools_popover)
                    })
                    // Painted last and occluding, so clicks on the menu never
                    // reach the session content laid out beneath it.
                    .when_some(runtime_popover, |composer_wrapper, runtime_popover| {
                        composer_wrapper.child(deferred(runtime_popover).with_priority(50))
                    })
                    .when_some(
                        references_popover,
                        |composer_wrapper, references_popover| {
                            composer_wrapper.child(references_popover)
                        },
                    )
                    .when_some(execution_popover, |composer_wrapper, execution_popover| {
                        // Menus stay above the card even though the tray
                        // surface itself is deliberately painted behind it.
                        composer_wrapper.child(execution_popover)
                    })
                    .when_some(conflict_menu, |composer_wrapper, conflict_menu| {
                        composer_wrapper.child(conflict_menu)
                    }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn nav_projection_sync_does_not_schedule_another_parent_frame(cx: &mut gpui::TestAppContext) {
        struct Projection {
            state: ListState,
            items: Arc<Vec<ConversationNavTurn>>,
        }
        let turn = |prompt: &str| ConversationNavTurn {
            row: 0,
            prompt: prompt.into(),
            reply: None,
        };
        let notifications = Rc::new(Cell::new(0));
        let observed = notifications.clone();
        let projection = cx.new(|_| Projection {
            state: ListState::new(2, gpui::ListAlignment::Top, px(0.0)),
            items: Arc::new(vec![turn("first")]),
        });
        let subscription =
            cx.update(|cx| cx.observe(&projection, move |_, _| observed.set(observed.get() + 1)));
        for title in ["first", "changed"] {
            projection.update(cx, |projection, cx| {
                sync_nav_projection(
                    &mut projection.state,
                    &mut projection.items,
                    ListState::new(3, gpui::ListAlignment::Top, px(0.0)),
                    Arc::new(vec![turn(title)]),
                    cx,
                );
            });
            cx.run_until_parked();
            assert_eq!(
                projection.read_with(cx, |p, _| p.items[0].prompt.clone()),
                title
            );
        }
        assert_eq!(
            notifications.get(),
            0,
            "a nav already being constructed must not invalidate its cached parent again"
        );
        drop(subscription);
    }

    fn command_run(command: &str, output: Option<&str>) -> backend_protocol::ActionType {
        backend_protocol::ActionType::CommandRun {
            command: command.to_string(),
            description: None,
            result: output.map(|output| {
                backend_protocol::CommandRunResult::new(None, Some(output.to_string()))
            }),
        }
    }

    #[test]
    fn a_command_card_projects_its_prompt_line_and_output() {
        let action = command_run("cargo build -p app", Some("Compiling app\nFinished\n\n"));
        assert_eq!(
            join_row_segments(&tool_detail_card_segments(&action, "unused", Locale::En)),
            "$ cargo build -p app\nCompiling app\nFinished"
        );
    }

    #[test]
    fn a_command_card_distinguishes_empty_output_from_no_result() {
        let action = command_run("ls", Some("   \n"));
        assert_eq!(
            join_row_segments(&tool_detail_card_segments(&action, "unused", Locale::En)),
            "$ ls\nNo output produced."
        );
        let action = command_run("ls", None);
        assert_eq!(
            join_row_segments(&tool_detail_card_segments(&action, "unused", Locale::En)),
            "$ ls"
        );
    }

    #[test]
    fn an_edit_card_claims_its_file_name_then_each_hunk_as_code() {
        let action = backend_protocol::ActionType::FileEdit {
            path: "/Users/me/app/src/file.rs".into(),
            changes: vec![
                backend_protocol::FileChange::Write {
                    content: "one\n\ntwo".into(),
                },
                backend_protocol::FileChange::Edit {
                    unified_diff: "--- a//Users/me/app/src/file.rs\n\
                                   +++ b//Users/me/app/src/file.rs\n\
                                   @@ -1,2 +1,2 @@\n-one\n+three\n--- dashes\n\
                                   @@ -9,1 +9,1 @@ fn tail()\n-x\n+y\n"
                        .into(),
                    has_line_numbers: true,
                },
                backend_protocol::FileChange::Delete,
            ],
        };
        // The step stays expandable: its summary is the path, its detail non-empty.
        let (summary, detail) = tool_action_summary(&action, "Edit", Locale::En);
        assert_eq!(summary, "/Users/me/app/src/file.rs");
        assert!(!detail.trim().is_empty());
        let segments = tool_detail_card_segments(&action, &detail, Locale::En);
        assert_eq!(
            segments
                .iter()
                .map(|(text, _)| text.as_str())
                .collect::<Vec<_>>(),
            vec![
                "file.rs",
                "one\n\ntwo",
                "one\nthree\n-- dashes",
                "x\ny",
                "\u{2212} Deleted",
            ],
            "no patch header and no range line is copied, blank lines are"
        );
    }

    #[test]
    fn every_other_tool_card_projects_its_serialized_detail() {
        let action = backend_protocol::ActionType::Search {
            query: "needle".into(),
        };
        assert_eq!(
            join_row_segments(&tool_detail_card_segments(&action, "one\ntwo", Locale::En)),
            "one\ntwo"
        );
        assert!(tool_detail_card_segments(&action, "", Locale::En).is_empty());
    }

    #[test]
    fn a_step_line_joins_its_verb_and_summary_with_one_space() {
        let segments = vec![
            ("Ran".to_string(), SegmentJoin::NewLine),
            ("cargo build".to_string(), SegmentJoin::SameLine),
            ("Read".to_string(), SegmentJoin::NewLine),
            (String::new(), SegmentJoin::SameLine),
        ];
        assert_eq!(join_row_segments(&segments), "Ran cargo build\nRead");
    }

    #[test]
    fn only_annotations_containing_a_line_break_can_collapse() {
        assert!(!annotation_is_multiline("one line"));
        assert!(annotation_is_multiline("one\ntwo"));
        assert!(!annotation_is_multiline(&"x".repeat(181)));
        assert!(annotation_is_multiline("one\n"));
    }
}

#[cfg(test)]
mod link_outline_tests {
    use super::*;
    #[test]
    fn wrapped_link_uses_each_lines_glyph_extent_not_paragraph_width() {
        let rect = |x, y, w| Bounds::new(point(px(x), px(y)), size(px(w), px(20.0)));
        assert_eq!(
            link_outline_runs([
                rect(310.0, 0.0, 8.0),
                rect(318.0, 0.0, 12.0),
                rect(0.0, 20.0, 9.0),
                rect(9.0, 20.0, 8.0)
            ]),
            vec![rect(310.0, 0.0, 20.0), rect(0.0, 20.0, 17.0)]
        );
    }
    #[test]
    fn glyph_at_a_wrap_boundary_is_painted_at_the_start_of_the_next_line() {
        // The start index resolves to the end of line one, the end index to
        // the glyph's right edge on line two.
        assert_eq!(
            glyph_bounds(
                point(px(312.0), px(0.0)),
                point(px(9.0), px(20.0)),
                px(9.0),
                px(20.0)
            ),
            Bounds::new(point(px(0.0), px(20.0)), size(px(9.0), px(20.0)))
        );
    }
    #[test]
    fn glyph_within_a_line_starts_at_its_own_position() {
        assert_eq!(
            glyph_bounds(
                point(px(40.0), px(20.0)),
                point(px(48.0), px(20.0)),
                px(8.0),
                px(20.0)
            ),
            Bounds::new(point(px(40.0), px(20.0)), size(px(8.0), px(20.0)))
        );
    }
    #[test]
    fn empty_or_zero_width_glyphs_do_not_add_an_outline_on_the_next_line() {
        let rect = |x, y, w| Bounds::new(point(px(x), px(y)), size(px(w), px(20.0)));
        assert_eq!(
            link_outline_runs([rect(60.0, 0.0, 16.0), rect(0.0, 20.0, 0.0)]),
            vec![rect(60.0, 0.0, 16.0)]
        );
    }
}

#[cfg(test)]
mod surface_choice_tests {
    use super::*;

    #[test]
    fn home_tab_shows_the_conversation_as_soon_as_its_prompt_is_submitted() {
        assert!(!shows_conversation(&TabKind::Overview, false));
        assert!(shows_conversation(&TabKind::Overview, true));
    }

    #[test]
    fn new_chat_tab_shows_the_conversation_as_soon_as_its_prompt_is_submitted() {
        let new_chat = TabKind::Session {
            task_id: None,
            run_id: None,
        };
        assert!(!shows_conversation(&new_chat, false));
        assert!(shows_conversation(&new_chat, true));
    }

    #[test]
    fn session_with_a_task_always_shows_the_conversation() {
        let session = TabKind::Session {
            task_id: Some(backend_protocol::TaskId::from_uuid(Uuid::from_u128(1))),
            run_id: None,
        };
        assert!(shows_conversation(&session, false));
    }

    #[test]
    fn non_conversation_tabs_never_show_the_conversation() {
        assert!(!shows_conversation(&TabKind::Settings, true));
        assert!(!shows_conversation(&TabKind::Automations, true));
    }
}

/// A conversation image: the backend serves server-relative URLs (image
/// proxies and resolved local files); any other URL is remote.
fn conversation_image(url: String) -> crate::user_images::UserImage {
    if url.starts_with('/') && !url.starts_with("//") {
        crate::user_images::backend_img(url)
    } else {
        crate::user_images::user_img(url)
    }
}

/// The accessibility scope of a tab's transcript rows.
pub(super) fn transcript_accessibility_scope(tab_id: TabId) -> String {
    format!("transcript:{tab_id}")
}

/// What a transcript row is to assistive technology: whose words or what
/// kind of row, reading its text.
fn transcript_row_node(
    row: &RichConversationRow,
    locale: Locale,
) -> super::accessibility::painted::PaintedNode {
    use super::accessibility::conversation_entry_role_label;
    let label = match &row.kind {
        RichConversationRowKind::User(entry)
        | RichConversationRowKind::Entry { entry, .. }
        | RichConversationRowKind::AssistantBlock { entry, .. } => {
            conversation_entry_role_label(entry, locale).to_owned()
        }
        RichConversationRowKind::ThinkingSteps { label, .. } => label
            .clone()
            .unwrap_or_else(|| locale.original_text(T::ThinkingLabel).to_owned()),
        RichConversationRowKind::AutomationRun(_) => {
            locale.original_text(T::AutomationsTitle).to_owned()
        }
        RichConversationRowKind::TurnTime(_) => String::new(),
    };
    super::accessibility::painted::PaintedNode::content(
        accesskit::Role::ListItem,
        label,
        row.search_text.clone(),
    )
}

#[cfg(test)]
mod transcript_accessibility_tests {
    use super::*;

    #[test]
    fn transcript_rows_name_their_kind_and_read_their_text() {
        let time = RichConversationRow {
            group_key: "time".into(),
            kind: RichConversationRowKind::TurnTime("2026-12-05T00:00:00Z".into()),
            search_text: "12:00".into(),
            spacing_after: 0.0,
        };
        let node = transcript_row_node(&time, Locale::En);
        let steps = RichConversationRow {
            group_key: "steps".into(),
            kind: RichConversationRowKind::ThinkingSteps {
                key: "steps".into(),
                entries: Vec::new(),
                live: false,
                awaiting_approval: false,
                label: Some("Read 2 files".into()),
            },
            search_text: "Read notes.txt".into(),
            spacing_after: 0.0,
        };
        let steps_node = transcript_row_node(&steps, Locale::En);
        assert_eq!(node.published_for_test(), ("", Some("12:00")));
        assert_eq!(
            steps_node.published_for_test(),
            ("Read 2 files", Some("Read notes.txt"))
        );
    }
}
