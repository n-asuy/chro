//! A styled vertical scrollbar for a virtualized `list`, matching the
//! reference's `.show-scrollbar`: a 10px transparent track whose thumb is the
//! scrollbar token at 40% (60% while hovered or dragged), visible whenever the
//! content overflows. Pressing the thumb drags it; pressing the track jumps the
//! thumb's center to the pointer.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use ui_core::host::Tick;

use gpui::{
    fill, point, px, size, App, Bounds, CursorStyle, DispatchPhase, Element, ElementId,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, LayoutId, ListState, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Position, ScrollHandle, Style, Window,
};

use crate::palette as p;

const TRACK_WIDTH: f32 = 10.0;
const THUMB_RADIUS: f32 = 2.0;

pub(in crate::shell) fn list_scrollbar(
    id: impl Into<ElementId>,
    state: ListState,
) -> ListScrollbar {
    ListScrollbar {
        id: id.into(),
        state: ScrollSource::List(state),
        auto_hide: None,
        horizontal_viewport: None,
    }
}

pub(in crate::shell) fn scroll_handle_scrollbar(
    id: impl Into<ElementId>,
    state: ScrollHandle,
) -> ListScrollbar {
    ListScrollbar {
        id: id.into(),
        state: ScrollSource::Handle(state),
        auto_hide: None,
        horizontal_viewport: None,
    }
}

#[derive(Clone)]
enum ScrollSource {
    List(ListState),
    Handle(ScrollHandle),
}

impl ScrollSource {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        match self {
            Self::List(state) => state.viewport_bounds(),
            Self::Handle(state) => state.bounds(),
        }
    }
    fn max_offset_for_scrollbar(&self) -> gpui::Point<Pixels> {
        match self {
            Self::List(state) => state.max_offset_for_scrollbar(),
            Self::Handle(state) => state.max_offset(),
        }
    }
    fn scroll_px_offset_for_scrollbar(&self) -> gpui::Point<Pixels> {
        match self {
            Self::List(state) => state.scroll_px_offset_for_scrollbar(),
            Self::Handle(state) => state.offset(),
        }
    }
    fn set_offset_from_scrollbar(&self, offset: gpui::Point<Pixels>) {
        match self {
            Self::List(state) => state.set_offset_from_scrollbar(offset),
            Self::Handle(state) => state.set_offset(point(state.offset().x, offset.y)),
        }
    }
    fn scrollbar_drag_started(&self) {
        if let Self::List(state) = self {
            state.scrollbar_drag_started();
        }
    }
    fn scrollbar_drag_ended(&self) {
        if let Self::List(state) = self {
            state.scrollbar_drag_ended();
        }
    }
}

pub(in crate::shell) struct ListScrollbar {
    id: ElementId,
    state: ScrollSource,
    auto_hide: Option<Duration>,
    horizontal_viewport: Option<ScrollHandle>,
}

impl ListScrollbar {
    pub(in crate::shell) fn follow_horizontal_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.horizontal_viewport = Some(handle.clone());
        self
    }
    pub(in crate::shell) fn auto_hide(mut self, delay: Duration) -> Self {
        self.auto_hide = Some(delay);
        self
    }
}

fn scrollbar_visible(
    last_scroll: Option<Tick>,
    now: Tick,
    delay: Duration,
    dragging: bool,
) -> bool {
    dragging || last_scroll.is_some_and(|at| crate::motion::elapsed(now, at) < delay)
}

/// Pointer state kept across frames: where inside the thumb the pointer
/// grabbed it, and whether the track was hovered when last painted.
#[derive(Clone, Default)]
struct PointerState {
    grab: Rc<Cell<Option<Pixels>>>,
    hovered: Rc<Cell<bool>>,
    last_scroll: Rc<Cell<Option<Tick>>>,
    last_offset: Rc<Cell<Option<Pixels>>>,
}

pub(in crate::shell) struct ScrollbarLayout {
    hitbox: Option<Hitbox>,
    pointer: PointerState,
    thumb: Bounds<Pixels>,
    scroll_max: Pixels,
}

/// The thumb's rectangle inside `track` for a list scrolled `offset` pixels
/// down out of `scroll_max`, or `None` when nothing overflows.
fn thumb_bounds(
    track: Bounds<Pixels>,
    viewport: Pixels,
    scroll_max: Pixels,
    offset: Pixels,
) -> Option<Bounds<Pixels>> {
    let thumb = ui_core::scrollbar_thumb(
        f32::from(viewport),
        f32::from(viewport + scroll_max),
        f32::from(offset),
        f32::from(track.size.height),
        ui_core::SCROLLBAR_MIN_THUMB,
    )?;
    Some(Bounds::new(
        point(track.origin.x, track.origin.y + px(thumb.offset)),
        size(track.size.width, px(thumb.length)),
    ))
}

/// The scroll offset that puts the thumb's top edge at `thumb_top`.
fn offset_for_thumb_top(
    track: Bounds<Pixels>,
    thumb_height: Pixels,
    scroll_max: Pixels,
    thumb_top: Pixels,
) -> Pixels {
    let travel = track.size.height - thumb_height;
    if travel <= Pixels::ZERO {
        return Pixels::ZERO;
    }
    let progress = ((thumb_top - track.origin.y) / travel).clamp(0.0, 1.0);
    scroll_max * progress
}

impl Element for ListScrollbar {
    type RequestLayoutState = ();
    type PrepaintState = Option<ScrollbarLayout>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style {
            position: Position::Absolute,
            ..Style::default()
        };
        style.inset.top = px(0.0).into();
        style.inset.bottom = px(0.0).into();
        style.inset.right = px(0.0).into();
        style.size.width = px(TRACK_WIDTH).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let mut bounds = bounds;
        if let Some(handle) = &self.horizontal_viewport {
            bounds.origin.x = handle.bounds().right() - bounds.size.width;
        }
        let viewport = self.state.viewport_bounds().size.height;
        let scroll_max = self.state.max_offset_for_scrollbar().y;
        let offset = -self.state.scroll_px_offset_for_scrollbar().y;
        let thumb = thumb_bounds(bounds, viewport, scroll_max, offset)?;
        let pointer = window.with_element_state(id.expect("scrollbar has an id"), |state, _| {
            let state: PointerState = state.unwrap_or_default();
            (state.clone(), state)
        });
        let now = crate::shell::host::ShellHost::now(cx);
        if pointer
            .last_offset
            .replace(Some(offset))
            .is_some_and(|previous| previous != offset)
        {
            pointer.last_scroll.set(Some(now));
        }
        let visible = self.auto_hide.is_none_or(|delay| {
            scrollbar_visible(
                pointer.last_scroll.get(),
                now,
                delay,
                pointer.grab.get().is_some(),
            )
        });
        if self.auto_hide.is_some() && visible && pointer.grab.get().is_none() {
            window.request_animation_frame();
        }
        Some(ScrollbarLayout {
            hitbox: visible.then(|| window.insert_hitbox(bounds, HitboxBehavior::BlockMouse)),
            pointer,
            thumb,
            scroll_max,
        })
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        layout: &mut Self::PrepaintState,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let Some(layout) = layout.take() else {
            return;
        };
        let pointer = layout.pointer;
        let Some(hitbox) = layout.hitbox else {
            return;
        };
        let hovered = hitbox.is_hovered(window);
        pointer.hovered.set(hovered);
        let active = pointer.grab.get().is_some() || hovered;
        window.set_cursor_style(CursorStyle::Arrow, &hitbox);
        window.paint_quad(
            fill(layout.thumb, p::scrollbar_thumb(active)).corner_radii(px(THUMB_RADIUS)),
        );

        let thumb = layout.thumb;
        let scroll_max = layout.scroll_max;
        let hover_hitbox = hitbox.clone();
        let state = self.state.clone();
        let grab = pointer.grab.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !hitbox.is_hovered(window)
            {
                return;
            }
            let y = event.position.y;
            let offset_in_thumb = if thumb.contains(&event.position) {
                y - thumb.origin.y
            } else {
                let centered = thumb.size.height / 2.0;
                let offset =
                    offset_for_thumb_top(bounds, thumb.size.height, scroll_max, y - centered);
                state.set_offset_from_scrollbar(point(Pixels::ZERO, -offset));
                centered
            };
            state.scrollbar_drag_started();
            grab.set(Some(offset_in_thumb));
            window.refresh();
            window.prevent_default();
            cx.stop_propagation();
        });

        let state = self.state.clone();
        let grab = pointer.grab.clone();
        let was_hovered = pointer.hovered;
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if hover_hitbox.is_hovered(window) != was_hovered.get() {
                window.refresh();
            }
            let Some(offset_in_thumb) = grab.get() else {
                return;
            };
            if !event.dragging() {
                return;
            }
            let offset = offset_for_thumb_top(
                bounds,
                thumb.size.height,
                scroll_max,
                event.position.y - offset_in_thumb,
            );
            state.set_offset_from_scrollbar(point(Pixels::ZERO, -offset));
            window.refresh();
            cx.stop_propagation();
        });

        let state = self.state.clone();
        let grab = pointer.grab;
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble
                && event.button == MouseButton::Left
                && grab.take().is_some()
            {
                state.scrollbar_drag_ended();
                pointer
                    .last_scroll
                    .set(Some(crate::shell::host::ShellHost::now(cx)));
                window.refresh();
            }
        });
    }
}

/// The smallest logical offset that reveals an interval, including oversized cells.
pub(in crate::shell) fn nearest_axis_offset(
    start: f32,
    length: f32,
    offset: f32,
    viewport: f32,
) -> f32 {
    let end = start + length;
    if (start < offset && end > offset + viewport) || (start >= offset && end <= offset + viewport)
    {
        offset
    } else if (start < offset && length <= viewport)
        || (end > offset + viewport && length > viewport)
    {
        start
    } else {
        end - viewport
    }
    .max(0.0)
}

pub(in crate::shell) fn reveal_horizontal_interval(handle: &ScrollHandle, start: f32, length: f32) {
    let viewport = f32::from(handle.bounds().size.width);
    if viewport <= 0.0 {
        return;
    }
    let current = handle.offset();
    let target = nearest_axis_offset(start, length, f32::from(-current.x), viewport)
        .min(f32::from(handle.max_offset().x));
    if px(-target) != current.x {
        handle.set_offset(point(px(-target), current.y));
    }
}

pub(in crate::shell) fn center_list_row(state: &ListState, index: usize, height: f32) -> bool {
    let viewport = f32::from(state.viewport_bounds().size.height);
    if viewport <= 0.0 {
        return false;
    }
    state.scroll_to(centered_list_offset(
        index,
        state.item_count(),
        height,
        viewport,
    ));
    true
}

fn centered_list_offset(
    index: usize,
    count: usize,
    height: f32,
    viewport: f32,
) -> gpui::ListOffset {
    // ListOffset starts rendering at item_ix. A negative intra-item offset
    // leaves a gap; it does not bring preceding rows into the viewport.
    // Center in content coordinates, clamp at both ends, then normalize to
    // the first visible row and a nonnegative offset within that row.
    let target = ((index.min(count.saturating_sub(1)) as f32 + 0.5) * height - viewport / 2.0)
        .clamp(0.0, (count as f32 * height - viewport).max(0.0));
    let item_ix = (target / height).floor() as usize;
    gpui::ListOffset {
        item_ix,
        offset_in_item: px(target - item_ix as f32 * height),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centering_a_tree_row_keeps_preceding_rows_and_clamps_to_the_content() {
        // Root, image-00, image-01 in a 918pt viewport: the old negative
        // intra-row offset omitted the first two rows and painted a 445pt gap.
        let offset = centered_list_offset(2, 25, 28.0, 918.0);
        assert_eq!(offset.item_ix, 0);
        assert_eq!(offset.offset_in_item, px(0.0));

        let offset = centered_list_offset(30, 100, 28.0, 280.0);
        assert_eq!(offset.item_ix, 25);
        assert_eq!(offset.offset_in_item, px(14.0));

        let offset = centered_list_offset(99, 100, 28.0, 280.0);
        assert_eq!(offset.item_ix, 90);
        assert_eq!(offset.offset_in_item, px(0.0));

        // The same helper reveals lines in the plain text fallback view.
        let offset = centered_list_offset(30, 100, 20.0, 280.0);
        assert_eq!(offset.item_ix, 23);
        assert_eq!(offset.offset_in_item, px(10.0));

        for index in 0..25 {
            let offset = centered_list_offset(index, 25, 28.0, 918.0);
            assert_eq!(offset.item_ix, 0);
            assert_eq!(offset.offset_in_item, px(0.0));
        }
    }

    fn track() -> Bounds<Pixels> {
        Bounds::new(point(px(0.0), px(100.0)), size(px(10.0), px(400.0)))
    }

    #[test]
    fn nearest_axis_reveals_both_edges_without_moving_visible_or_spanning_cells() {
        assert_eq!(nearest_axis_offset(100.0, 50.0, 80.0, 200.0), 80.0);
        assert_eq!(nearest_axis_offset(20.0, 50.0, 80.0, 200.0), 20.0);
        assert_eq!(nearest_axis_offset(250.0, 50.0, 80.0, 200.0), 100.0);
        assert_eq!(nearest_axis_offset(20.0, 500.0, 80.0, 200.0), 80.0);
        assert_eq!(nearest_axis_offset(300.0, 500.0, 80.0, 200.0), 300.0);
        assert_eq!(nearest_axis_offset(20.0, 300.0, 200.0, 200.0), 120.0);
    }

    #[test]
    fn auto_hide_expires_600ms_after_the_last_scroll_and_keeps_a_drag_visible() {
        let now = Tick(1_000_000);
        let delay = Duration::from_millis(600);
        assert!(!scrollbar_visible(None, now, delay, false));
        assert!(scrollbar_visible(
            Some(now),
            now.saturating_add(Duration::from_millis(599)),
            delay,
            false
        ));
        assert!(!scrollbar_visible(
            Some(now),
            now.saturating_add(delay),
            delay,
            false
        ));
        assert!(scrollbar_visible(
            Some(now),
            now.saturating_add(delay * 2),
            delay,
            true
        ));
        assert!(scrollbar_visible(
            Some(now.saturating_add(delay)),
            now.saturating_add(delay),
            delay,
            false
        ));
    }

    #[test]
    fn no_thumb_when_the_content_fits() {
        assert_eq!(thumb_bounds(track(), px(400.0), px(0.0), px(0.0)), None);
    }

    #[test]
    fn the_thumb_tracks_the_scroll_offset() {
        let top = thumb_bounds(track(), px(400.0), px(400.0), px(0.0)).unwrap();
        assert_eq!(top.origin.y, px(100.0));
        assert_eq!(top.size.height, px(200.0));
        let bottom = thumb_bounds(track(), px(400.0), px(400.0), px(400.0)).unwrap();
        assert_eq!(bottom.origin.y, px(300.0));
    }

    #[test]
    fn dragging_the_thumb_maps_back_to_the_offset() {
        assert_eq!(
            offset_for_thumb_top(track(), px(200.0), px(400.0), px(200.0)),
            px(200.0)
        );
        assert_eq!(
            offset_for_thumb_top(track(), px(200.0), px(400.0), px(-50.0)),
            px(0.0)
        );
        assert_eq!(
            offset_for_thumb_top(track(), px(200.0), px(400.0), px(900.0)),
            px(400.0)
        );
    }
}
