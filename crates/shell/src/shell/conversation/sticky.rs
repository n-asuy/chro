//! Keeps the pinned header in the same selection and hit-test coordinate space.

use super::*;
use gpui::{
    AvailableSpace, ContentMask, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId,
};

fn sticky_fits(viewport: f32, header: f32) -> bool {
    viewport - header >= 260.0
}

#[test]
fn sticky_reserves_space_for_the_response() {
    assert!(!sticky_fits(331.0, 72.0));
    assert!(sticky_fits(332.0, 72.0));
    assert!(sticky_fits(600.0, 72.0));
}

#[derive(Default)]
pub(super) struct HeaderFrame {
    pub(super) viewport: Cell<Bounds<Pixels>>,
    pub(super) headers: RefCell<HashMap<usize, Bounds<Pixels>>>,
    pub(super) offsets: RefCell<HashMap<usize, Pixels>>,
    header_layouts: RefCell<HashMap<usize, LayoutId>>,
    row_layouts: RefCell<HashMap<usize, LayoutId>>,
    upward_input: Cell<Pixels>,
    first_row: Cell<Option<Bounds<Pixels>>>,
    previous_heights: RefCell<HashMap<usize, Pixels>>,
}

pub(super) struct UserHeader {
    pub element: AnyElement,
    pub row: usize,
    pub frame: Rc<HeaderFrame>,
}

impl Element for UserHeader {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = self.element.request_layout(window, cx);
        self.frame
            .header_layouts
            .borrow_mut()
            .insert(self.row, layout);
        (layout, ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // The row paints even while pinned so scrolling and selection hand-off
        // stay continuous when the pinned copy is collapsed or expanded.
        self.frame.headers.borrow_mut().insert(self.row, bounds);
        self.element.prepaint(window, cx);
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.paint(window, cx);
    }
}

pub(super) struct MeasuredRow {
    pub element: AnyElement,
    pub row: usize,
    pub frame: Rc<HeaderFrame>,
}

impl Element for MeasuredRow {
    type RequestLayoutState = ();
    type PrepaintState = ();
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = self.element.request_layout(window, cx);
        self.frame.row_layouts.borrow_mut().insert(self.row, layout);
        (layout, ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // A wheel event can move the logical top during list prepaint.
        // Only the first painted row owns that offset. Earlier measurements
        // change the scrollbar range but do not move the visible rows.
        if let Some(content) = self.frame.first_row.take() {
            if let Some(&old) = self.frame.previous_heights.borrow().get(&self.row) {
                let delta = bounds.size.height - old;
                if delta != Pixels::ZERO && bounds.top() + old < self.frame.viewport.get().bottom()
                {
                    // Ask List to retry prepaint in this frame. Moving the
                    // content viewport by the height change keeps this row's
                    // bottom (and hence its visible successor) in place.
                    window.request_autoscroll(Bounds::new(
                        content.origin + point(Pixels::ZERO, delta),
                        content.size,
                    ));
                }
            }
        }
        self.element.prepaint(window, cx);
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element.paint(window, cx);
    }
}

pub(super) struct Transcript {
    pub element: AnyElement,
    pub frame: Rc<HeaderFrame>,
    pub state: ListState,
    pub shell: Entity<ChroShell>,
    pub tab_id: TabId,
    pub content: ConversationListContent,
    pub scroll_is_scrolled: Rc<Cell<bool>>,
    pub anchor_following: Rc<Cell<bool>>,
    pub previous_top: Rc<Cell<f32>>,
    pub reset_scroll_baseline: Rc<Cell<bool>>,
    pub padding: Pixels,
    pub top_padding: Pixels,
    pub anchored: bool,
    pub center_row: Rc<Cell<Option<usize>>>,
    pub pending_keyboard: Rc<Cell<Option<KeyboardScroll>>>,
    pub pending_navigation: Rc<Cell<Option<usize>>>,
}

impl Transcript {
    fn prepare_scroll_anchor(&self, bounds: Bounds<Pixels>, resized: bool, cx: &App) {
        let mut travel = self.frame.upward_input.take();
        self.frame.first_row.set(None);
        if resized || self.reset_scroll_baseline.get() || self.state.is_scrollbar_dragging() {
            return;
        }
        // The list is mutably borrowed during row prepaint. Snapshot only
        // the heights that can reach its top, including the current row for
        // a metadata notification between wheel events. Elastic scrolling
        // consumes its pending input inside prepaint, scroll_by before it.
        let top = self.state.logical_scroll_top();
        let mut heights = self.frame.previous_heights.borrow_mut();
        heights.clear();
        travel -= top.offset_in_item;
        for row in (0..=top.item_ix).rev() {
            let Some(Some(height)) = self.state.measured_heights(row..row + 1).first().copied()
            else {
                break;
            };
            if let RichConversationRowKind::AssistantBlock {
                entry, block_index, ..
            } = &self.content.0[row].kind
            {
                let raw = &self.shell.read(cx).conversation_views.diagram_raw_blocks;
                if raw.is_empty()
                    || !block_index.is_some_and(|i| {
                        raw.contains(&format!("{}-{}-{i}", entry.run_id, entry.key))
                    })
                {
                    heights.insert(row, height);
                }
            }
            if row != top.item_ix {
                travel -= height;
            }
            if travel <= Pixels::ZERO {
                break;
            }
        }
        if !heights.is_empty() {
            self.frame.first_row.set(Some(Bounds::new(
                bounds.origin + point(Pixels::ZERO, self.top_padding),
                size(bounds.size.width, bounds.size.height - self.padding),
            )));
        }
    }

    fn notify_list(&self, cx: &mut App) {
        let shell = self.shell.clone();
        let tab_id = self.tab_id;
        cx.defer(move |cx| {
            let view = shell
                .read(cx)
                .conversation_views
                .list_views
                .borrow()
                .get(&tab_id)
                .cloned();
            if let Some(view) = view {
                view.update(cx, |_, cx| cx.notify());
            }
        });
    }
}

impl Element for Transcript {
    type RequestLayoutState = ();
    type PrepaintState = Option<AnyElement>;
    fn id(&self) -> Option<ElementId> {
        None
    }
    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.frame.header_layouts.borrow_mut().clear();
        self.frame.row_layouts.borrow_mut().clear();
        self.frame.offsets.borrow_mut().clear();
        (self.element.request_layout(window, cx), ())
    }
    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let previous_viewport = self.frame.viewport.replace(bounds);
        let viewport_changed = previous_viewport.size != bounds.size;
        // Keep the tail attached through text reflow, like a viewport resize
        // observer. The first layout must retain any restored reader position.
        if viewport_changed
            && previous_viewport.size.width > Pixels::ZERO
            && previous_viewport.size.height > Pixels::ZERO
            && !self.anchored
            && self
                .shell
                .read(cx)
                .conversation_views
                .follow_bottom
                .get(&self.tab_id)
                .copied()
                .unwrap_or(true)
        {
            pin_conversation_list_to_bottom(&self.state);
        }
        self.frame.headers.borrow_mut().clear();
        self.prepare_scroll_anchor(bounds, viewport_changed, cx);
        self.element.prepaint(window, cx);
        // Read after list prepaint: its callback runs under a mutable borrow and
        // its visible range still describes the previous painted position.
        let top_padding = self.top_padding;
        for (row, header_id) in self.frame.header_layouts.borrow().iter() {
            if let Some(row_id) = self.frame.row_layouts.borrow().get(row) {
                let offset =
                    window.layout_bounds(*header_id).top() - window.layout_bounds(*row_id).top();
                self.frame.offsets.borrow_mut().insert(*row, offset);
            }
        }
        let current = -self.state.scroll_px_offset_for_scrollbar().y;
        let painted_top_row = self.state.logical_scroll_top().item_ix;
        if let Some(row) = self.pending_navigation.take() {
            let offset = self
                .frame
                .offsets
                .borrow()
                .get(&row)
                .copied()
                .unwrap_or(Pixels::ZERO)
                + top_padding;
            let current_top = self.state.logical_scroll_top();
            self.state.scroll_to(ListOffset {
                item_ix: row,
                offset_in_item: Pixels::ZERO,
            });
            let row_top = -self.state.scroll_px_offset_for_scrollbar().y;
            self.state.scroll_to(current_top);
            let distance =
                scrolling::navigation_target(f32::from(row_top + offset)) - f32::from(current);
            self.state.scroll_to_animated(
                ListOffset {
                    item_ix: row,
                    offset_in_item: offset - px(8.0),
                },
                Duration::from_millis(scrolling::navigation_duration_ms(distance)),
            );
            window.request_animation_frame();
        }
        if let Some(row) = self.center_row.take() {
            if let Some(row_id) = self.frame.row_layouts.borrow().get(&row) {
                let height = window.layout_bounds(*row_id).size.height;
                self.state.scroll_to(ListOffset {
                    item_ix: row,
                    offset_in_item: Pixels::ZERO,
                });
                let row_top = -self.state.scroll_px_offset_for_scrollbar().y;
                let centered = scrolling::center_target(
                    f32::from(row_top + top_padding),
                    f32::from(height),
                    f32::from(bounds.size.height),
                );
                self.state.scroll_by(px(centered) - row_top);
                self.notify_list(cx);
            } else if let Some(row_bounds) = self.state.bounds_for_item(row) {
                let absolute_top = current + row_bounds.top() - bounds.top() + top_padding;
                let centered = scrolling::center_target(
                    f32::from(absolute_top),
                    f32::from(row_bounds.size.height),
                    f32::from(bounds.size.height),
                );
                self.state.scroll_to(self.state.logical_scroll_top());
                self.state.scroll_by(px(centered) - current);
                self.notify_list(cx);
            } else {
                self.state.scroll_to(ListOffset {
                    item_ix: row,
                    offset_in_item: Pixels::ZERO,
                });
                self.center_row.set(Some(row));
                self.notify_list(cx);
            }
        }
        if let Some(scroll) = self.pending_keyboard.take() {
            let shell = self.shell.clone();
            let tab_id = self.tab_id;
            cx.defer(move |cx| {
                let view = shell
                    .read(cx)
                    .conversation_views
                    .list_views
                    .borrow()
                    .get(&tab_id)
                    .cloned();
                if let Some(view) = view {
                    view.update(cx, |view, cx| view.start_keyboard_scroll(scroll, cx));
                }
            });
        }
        let top = f32::from(-self.state.scroll_px_offset_for_scrollbar().y);
        let maximum = f32::from(conversation_scroll_max(&self.state, self.padding));
        let previous = self.previous_top.replace(top);
        let baseline_reset = self.reset_scroll_baseline.replace(false);
        let previous = if baseline_reset { top } else { previous };
        let reported_following = self
            .shell
            .read(cx)
            .conversation_views
            .follow_bottom
            .get(&self.tab_id)
            .copied()
            .unwrap_or(true);
        let mut following = scrolling::follow_tail_after_layout(
            reported_following,
            previous,
            top,
            maximum,
            ui_core::FOLLOW_BOTTOM_TOLERANCE,
            viewport_changed,
        );
        if following && !viewport_changed && top > previous {
            following = (self.state.logical_scroll_top().item_ix..self.state.item_count())
                .all(|row| self.state.bounds_for_item(row).is_some());
        }
        if self
            .shell
            .read(cx)
            .conversation_views
            .latest_prompt_landing
            .contains(&self.tab_id)
        {
            following =
                scrolling::landing_follows_tail(top, maximum, ui_core::FOLLOW_BOTTOM_TOLERANCE);
        }
        let changed = self.scroll_is_scrolled.replace(!following) == following;
        self.anchor_following.set(following && self.anchored);
        let report = scrolling::scroll_report_due(scrolling::ScrollFrame {
            previous_top: previous,
            top,
            reported_following,
            following,
            baseline_reset,
        });
        if report || changed {
            let shell = self.shell.clone();
            let tab_id = self.tab_id;
            cx.defer(move |cx| {
                shell.update(cx, |shell, cx| {
                    if report {
                        shell.update_conversation_scroll_state(tab_id, top, !following, cx);
                    }
                    if changed {
                        if let Some(view) = shell
                            .conversation_views
                            .list_views
                            .borrow()
                            .get(&tab_id)
                            .cloned()
                        {
                            view.update(cx, |_, cx| cx.notify());
                        }
                    }
                });
            });
        }

        // A short request can still cover the response above an Edge question.
        let owner = self.shell.read(cx);
        if owner.is_edge() && owner.active_approval_for_tab(self.tab_id, cx).is_some() {
            return None;
        }
        let rest = scrolling::sticky_rest(owner.request_row_padding());
        let headers = self.frame.headers.borrow();
        let pinned_row = self
            .content
            .0
            .iter()
            .enumerate()
            .rev()
            .find_map(|(row, item)| {
                if !matches!(item.kind, RichConversationRowKind::User(_)) {
                    return None;
                }
                let crossed = headers.get(&row).map_or(row < painted_top_row, |header| {
                    header.top() < bounds.top() + px(rest)
                });
                crossed.then_some(row)
            })?;
        let next_top = headers
            .iter()
            .filter(|(row, _)| **row > pinned_row)
            .min_by_key(|(row, _)| **row)
            .map(|(_, header)| f32::from(header.top() - bounds.top()));
        drop(headers);
        let row = &self.content.0[pinned_row];
        let RichConversationRowKind::User(entry) = &row.kind else {
            return None;
        };
        let pointer_shell = self.shell.clone();
        let menu_shell = self.shell.clone();
        let tab_id = self.tab_id;
        let registry = self
            .shell
            .read(cx)
            .conversation_views
            .selection_registry(tab_id);
        let mut overlay = self.shell.update(cx, |shell, cx| {
            let registry = shell.conversation_views.selection_registry(self.tab_id);
            registry.borrow_mut().begin_row(pinned_row);
            let message = shell.pinned_user_message(self.tab_id, entry, cx);
            div()
                .id(SharedString::from(format!(
                    "conversation-sticky-header-{tab_id}"
                )))
                .w_full()
                // Opaque in the transcript's own surface color, as the
                // reference's `bg-background`, so the answer scrolls under it.
                .bg(shell.transcript_surface())
                .block_mouse_except_scroll()
                .on_mouse_down(MouseButton::Left, move |event, _window, cx| {
                    pointer_shell.update(cx, |shell, cx| {
                        shell.begin_text_selection(tab_id, event, cx)
                    });
                })
                .on_mouse_down(MouseButton::Right, move |event, _window, cx| {
                    menu_shell.update(cx, |shell, cx| {
                        shell.open_conversation_context_menu(tab_id, event.position, cx)
                    });
                })
                .child(
                    div()
                        .w_full()
                        .max_w(px(CONTENT_MAX_WIDTH))
                        .mx_auto()
                        .child(message)
                        .children(SelectionRegistry::end_overlay_row(&registry)),
                )
                .into_any_element()
        });
        let measured = overlay.layout_as_root(
            size(
                AvailableSpace::Definite(bounds.size.width),
                AvailableSpace::MinContent,
            ),
            window,
            cx,
        );
        if !sticky_fits(bounds.size.height.into(), measured.height.into()) {
            return None;
        }
        let y = scrolling::sticky_top(rest, f32::from(measured.height), next_top);
        let visible_top = bounds.top().max(bounds.top() + px(y));
        let visible_bottom = bounds.bottom().min(bounds.top() + px(y) + measured.height);
        registry.borrow_mut().set_sticky_header(
            pinned_row,
            Bounds::from_corners(
                gpui::point(bounds.left(), visible_top),
                gpui::point(bounds.right(), visible_bottom.max(visible_top)),
            ),
        );
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            overlay.prepaint_at(gpui::point(bounds.left(), bounds.top() + px(y)), window, cx);
        });
        Some(overlay)
    }
    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        overlay: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let view = self
            .shell
            .read(cx)
            .conversation_views
            .list_views
            .borrow()
            .get(&self.tab_id)
            .cloned();
        let shell = self.shell.clone();
        let tab_id = self.tab_id;
        let frame = self.frame.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, _window, cx| {
            if phase == gpui::DispatchPhase::Capture && bounds.contains(&event.position) {
                let up = event.delta.pixel_delta(px(20.)).y.max(Pixels::ZERO);
                frame.upward_input.set(frame.upward_input.get() + up);
                shell.update(cx, |shell, _cx| shell.end_latest_prompt_landing(tab_id));
                if let Some(view) = &view {
                    view.update(cx, |view, _cx| {
                        view.keyboard_motion = None;
                        view.pending_keyboard.set(None);
                        view.pending_navigation.set(None);
                    });
                }
            }
        });
        self.element.paint(window, cx);
        if let Some(overlay) = overlay {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                overlay.paint(window, cx)
            });
        }
    }
}
