//! Main-window chrome per platform. No platform shows a system title bar:
//! macOS overlays its traffic lights on chro's title bar; on Windows and Linux
//! chro draws the minimize, maximize and close buttons at its right end. On
//! Windows the system still owns the frame (resize border, snap layouts) and
//! learns which title-bar areas are caption buttons or drag regions. On Linux
//! chro draws the whole frame (shadow, rounded corners, border, resize grip) when
//! the window manager grants client-side decorations, and falls back to the
//! window manager's frame when it does not (no compositor, or a manager that
//! insists on server-side decorations).

use std::cell::Cell;

use gpui::prelude::*;
use gpui::{
    canvas, div, point, px, AnyElement, Bounds, Corners, CursorStyle, Decorations, HitboxBehavior,
    MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ResizeEdge, Size, Tiling, Window,
    WindowControlArea,
};

use super::render::titlebar;
use crate::icons::icon;

/// Shadow around a client-decorated window; it doubles as the resize grip.
const SHADOW: Pixels = px(10.0);
const CORNER_RADIUS: Pixels = px(10.0);
/// A corner grip reaches this far along both edges.
const CORNER_GRIP: Pixels = px(18.0);

/// Whether chro draws the caption buttons in its title bar.
pub fn draws_caption_buttons(window: &Window) -> bool {
    match desktop() {
        Desktop::Mac => false,
        Desktop::Windows => true,
        Desktop::Linux => matches!(window.window_decorations(), Decorations::Client { .. }),
    }
}

/// Width the title bar keeps at its right end for its padding and, where chro
/// draws them, the caption buttons (and the bar's gap before them).
pub fn right_reserve(window: &Window) -> f32 {
    match desktop() {
        Desktop::Mac => titlebar::RIGHT_INSET,
        // Three 46px buttons flush with the window edge.
        Desktop::Windows => 3.0 * 46.0 + titlebar::GAP,
        Desktop::Linux if draws_caption_buttons(window) => {
            // Leading padding, three round buttons and the gaps between them.
            titlebar::RIGHT_INSET + 8.0 + 3.0 * titlebar::BUTTON + 2.0 * 8.0 + titlebar::GAP
        }
        Desktop::Linux => titlebar::RIGHT_INSET,
    }
}

/// Minimize, maximize or restore, and close, at the title bar's right end.
pub fn caption_buttons(window: &Window) -> AnyElement {
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    let windows = desktop() == Desktop::Windows;
    let button = |id: &'static str, glyph: &'static str, area: WindowControlArea| {
        let close = area == WindowControlArea::Close;
        let hover_bg = if close && windows {
            gpui::rgb(0xc42b1c)
        } else {
            titlebar::hover()
        };
        let base = div()
            .id(id)
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .window_control_area(area)
            .hover(move |style| style.bg(hover_bg))
            .child(icon(glyph, titlebar::ICON, titlebar::muted()));
        // Windows caption buttons fill the bar's height edge to edge; Linux
        // desktops use small round buttons.
        if windows {
            // The system presses the button itself: it minimizes, maximizes or
            // restores (and offers snap layouts), and closes. Handling the
            // click here as well would keep it from doing so.
            base.w(px(46.0)).h_full()
        } else {
            base.size(px(titlebar::BUTTON))
                .rounded_full()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, _| match area {
                    WindowControlArea::Min => window.minimize_window(),
                    WindowControlArea::Max => window.zoom_window(),
                    WindowControlArea::Close => window.remove_window(),
                    WindowControlArea::Drag => {}
                })
        }
    };
    div()
        .id("window-caption-buttons")
        .flex_none()
        .h_full()
        .flex()
        .items_center()
        .when(!windows, |row| row.gap(px(8.0)).pl(px(8.0)))
        .when(controls.minimize, |row| {
            row.child(button("window-minimize", "minus", WindowControlArea::Min))
        })
        .when(controls.maximize, |row| {
            row.child(button(
                "window-maximize",
                if maximized { "copy" } else { "square" },
                WindowControlArea::Max,
            ))
        })
        .child(button("window-close", "x", WindowControlArea::Close))
        .into_any_element()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Desktop {
    Mac,
    Windows,
    Linux,
}

/// The host platform's window chrome; a browser page draws none of its own,
/// as on Linux it draws the caption buttons inside the page.
fn desktop() -> Desktop {
    match crate::shell::host::platform() {
        ui_core::host::Platform::Mac => Desktop::Mac,
        ui_core::host::Platform::Windows => Desktop::Windows,
        ui_core::host::Platform::Linux | ui_core::host::Platform::Web => Desktop::Linux,
    }
}

/// What a left press in a title-bar drag region does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    /// AppKit drags from the press and still reports a following double click.
    MoveNow,
    /// An X11 or Wayland move hands the pointer to the window manager, which
    /// would swallow a second click; the move starts once the pointer moves.
    MoveOnDrag,
    /// The user's "double-click a title bar" system preference.
    SystemDoubleClick,
    Zoom,
    /// Windows drags, snaps and maximizes from caption areas itself.
    System,
}

fn title_bar_press(desktop: Desktop, click_count: usize) -> Press {
    match (desktop, click_count) {
        (Desktop::Windows, _) => Press::System,
        (Desktop::Mac, 2) => Press::SystemDoubleClick,
        (Desktop::Mac, _) => Press::MoveNow,
        (Desktop::Linux, 2) => Press::Zoom,
        (Desktop::Linux, _) => Press::MoveOnDrag,
    }
}

thread_local! {
    /// A left press in a drag region waiting for the pointer to move.
    static MOVE_ARMED: Cell<bool> = const { Cell::new(false) };
}

/// Makes an empty title-bar area behave like the system title bar: it moves
/// the window, double-clicking maximizes, and right-clicking opens the window
/// manager's menu.
pub fn drag_region<E: InteractiveElement>(region: E) -> E {
    region
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |event, window, _| {
            MOVE_ARMED.set(false);
            match title_bar_press(desktop(), event.click_count) {
                Press::MoveNow => window.start_window_move(),
                Press::MoveOnDrag => MOVE_ARMED.set(true),
                Press::SystemDoubleClick => window.titlebar_double_click(),
                Press::Zoom => window.zoom_window(),
                Press::System => {}
            }
        })
        .on_mouse_up(MouseButton::Left, |_, _, _| MOVE_ARMED.set(false))
        .on_mouse_down(MouseButton::Right, |event, window, _| {
            if window.window_controls().window_menu {
                window.show_window_menu(event.position);
            }
        })
}

/// Wraps the window's content in the client-drawn frame when the window
/// manager granted client-side decorations. On Linux it also starts an armed
/// title-bar move as soon as the pointer moves, wherever the pointer is by
/// then: a quick drag can leave the title bar before the first motion event.
pub fn frame(content: AnyElement, window: &mut Window) -> AnyElement {
    if desktop() != Desktop::Linux {
        return content;
    }
    let armed_move = canvas(
        |_, _, _| (),
        |_, _, window, _| {
            // Capture phase: the content stops mouse-move bubbling.
            window.on_mouse_event(|event: &MouseMoveEvent, phase, window, _| {
                if phase.capture()
                    && event.pressed_button == Some(MouseButton::Left)
                    && MOVE_ARMED.replace(false)
                {
                    window.start_window_move();
                }
            });
        },
    )
    .absolute()
    .size_full();
    let Decorations::Client { tiling } = window.window_decorations() else {
        window.set_client_inset(px(0.0));
        return div()
            .size_full()
            .relative()
            .child(content)
            .child(armed_move)
            .into_any_element();
    };
    window.set_client_inset(SHADOW);
    let radii = corner_radii(tiling);
    // Descendants paint square corners; the renderer erases what lies outside
    // the rounded outline once the frame is drawn.
    window.set_window_corner_mask(content_bounds(window.viewport_size(), tiling), radii);
    let shadow = |tiled: bool| if tiled { px(0.0) } else { SHADOW };
    div()
        .id("window-frame")
        .size_full()
        .relative()
        .pt(shadow(tiling.top))
        .pb(shadow(tiling.bottom))
        .pl(shadow(tiling.left))
        .pr(shadow(tiling.right))
        // The cursor shape follows the pointer across the grip.
        .on_mouse_move(|_, window, _| window.refresh())
        .child(armed_move)
        .child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
                move |bounds, hitbox, window, _| {
                    let pointer = window.mouse_position();
                    if let Some(edge) = resize_edge(pointer, bounds.size, tiling) {
                        window.set_cursor_style(cursor(edge), &hitbox);
                    }
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                        if !phase.bubble() || event.button != MouseButton::Left {
                            return;
                        }
                        if let Some(edge) = resize_edge(event.position, bounds.size, tiling) {
                            window.start_window_resize(edge);
                        }
                    });
                },
            )
            .absolute()
            .size_full(),
        )
        .child(
            div()
                .id("window-frame-content")
                .size_full()
                .relative()
                .overflow_hidden()
                .cursor(CursorStyle::Arrow)
                .rounded_tl(radii.top_left)
                .rounded_tr(radii.top_right)
                .rounded_br(radii.bottom_right)
                .rounded_bl(radii.bottom_left)
                .when(!tiling.is_tiled(), |content| {
                    content.shadow(vec![gpui::BoxShadow {
                        color: gpui::hsla(0.0, 0.0, 0.0, 0.28),
                        offset: point(px(0.0), px(1.0)),
                        blur_radius: SHADOW / 2.0,
                        spread_radius: px(0.0),
                        inset: false,
                    }])
                })
                // Moving over the content must not leave a resize cursor.
                .on_mouse_move(|_, _, cx| cx.stop_propagation())
                .child(content)
                // The outline is drawn over the content, whose square
                // corners would otherwise cover its rounded part.
                .when(!tiling.is_tiled(), |content| {
                    content.child(
                        div()
                            .absolute()
                            .inset_0()
                            .rounded_tl(radii.top_left)
                            .rounded_tr(radii.top_right)
                            .rounded_br(radii.bottom_right)
                            .rounded_bl(radii.bottom_left)
                            .border_1()
                            .border_color(titlebar::foreground_alpha(0.12)),
                    )
                }),
        )
        .into_any_element()
}

/// The content's rectangle inside the shadow band, in window coordinates.
fn content_bounds(viewport: Size<Pixels>, tiling: Tiling) -> Bounds<Pixels> {
    let inset = |tiled: bool| if tiled { px(0.0) } else { SHADOW };
    let (left, right) = (inset(tiling.left), inset(tiling.right));
    let (top, bottom) = (inset(tiling.top), inset(tiling.bottom));
    Bounds::new(
        gpui::point(left, top),
        gpui::size(
            viewport.width - left - right,
            viewport.height - top - bottom,
        ),
    )
}

/// A corner is rounded only where neither of its edges is tiled.
fn corner_radii(tiling: Tiling) -> Corners<Pixels> {
    let radius = |a: bool, b: bool| if a || b { px(0.0) } else { CORNER_RADIUS };
    Corners {
        top_left: radius(tiling.top, tiling.left),
        top_right: radius(tiling.top, tiling.right),
        bottom_right: radius(tiling.bottom, tiling.right),
        bottom_left: radius(tiling.bottom, tiling.left),
    }
}

fn cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// The edge a pointer at `point` (window coordinates) grips, if it lies in
/// the shadow band around the content. Tiled edges have no band.
fn resize_edge(point: Point<Pixels>, size: Size<Pixels>, tiling: Tiling) -> Option<ResizeEdge> {
    let inner = Bounds::new(
        gpui::point(SHADOW, SHADOW),
        gpui::size(size.width - SHADOW * 2.0, size.height - SHADOW * 2.0),
    );
    if inner.contains(&point) {
        return None;
    }
    let top = point.y < CORNER_GRIP && !tiling.top;
    let bottom = point.y > size.height - CORNER_GRIP && !tiling.bottom;
    let left = point.x < CORNER_GRIP && !tiling.left;
    let right = point.x > size.width - CORNER_GRIP && !tiling.right;
    let edge = match (top, bottom, left, right) {
        (true, _, true, _) => ResizeEdge::TopLeft,
        (true, _, _, true) => ResizeEdge::TopRight,
        (_, true, true, _) => ResizeEdge::BottomLeft,
        (_, true, _, true) => ResizeEdge::BottomRight,
        _ if point.y < SHADOW && !tiling.top => ResizeEdge::Top,
        _ if point.y > size.height - SHADOW && !tiling.bottom => ResizeEdge::Bottom,
        _ if point.x < SHADOW && !tiling.left => ResizeEdge::Left,
        _ if point.x > size.width - SHADOW && !tiling.right => ResizeEdge::Right,
        _ => return None,
    };
    Some(edge)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32, y: f32) -> Point<Pixels> {
        point(px(x), px(y))
    }

    const SIZE: Size<Pixels> = Size {
        width: px(800.0),
        height: px(600.0),
    };

    #[test]
    fn the_content_sits_inside_the_shadow_band_except_on_tiled_edges() {
        let viewport = gpui::size(px(800.0), px(600.0));
        assert_eq!(
            content_bounds(viewport, Tiling::default()),
            Bounds::new(point(px(10.0), px(10.0)), gpui::size(px(780.0), px(580.0)))
        );
        let left_half = Tiling {
            top: true,
            bottom: true,
            left: true,
            right: false,
        };
        assert_eq!(
            content_bounds(viewport, left_half),
            Bounds::new(point(px(0.0), px(0.0)), gpui::size(px(790.0), px(600.0)))
        );
        assert_eq!(
            content_bounds(viewport, Tiling::tiled()),
            Bounds::new(point(px(0.0), px(0.0)), viewport)
        );
    }

    #[test]
    fn only_corners_between_two_free_edges_are_rounded() {
        assert_eq!(corner_radii(Tiling::default()), Corners::all(CORNER_RADIUS));
        assert_eq!(corner_radii(Tiling::tiled()), Corners::all(px(0.0)));
        let left_half = Tiling {
            top: true,
            bottom: true,
            left: true,
            right: false,
        };
        assert_eq!(corner_radii(left_half), Corners::all(px(0.0)));
        let snapped_left = Tiling {
            left: true,
            ..Tiling::default()
        };
        assert_eq!(
            corner_radii(snapped_left),
            Corners {
                top_left: px(0.0),
                top_right: CORNER_RADIUS,
                bottom_right: CORNER_RADIUS,
                bottom_left: px(0.0),
            }
        );
    }

    #[test]
    fn title_bar_presses_follow_each_desktop() {
        assert_eq!(title_bar_press(Desktop::Mac, 1), Press::MoveNow);
        assert_eq!(title_bar_press(Desktop::Mac, 2), Press::SystemDoubleClick);
        assert_eq!(title_bar_press(Desktop::Linux, 1), Press::MoveOnDrag);
        assert_eq!(title_bar_press(Desktop::Linux, 2), Press::Zoom);
        assert_eq!(title_bar_press(Desktop::Windows, 1), Press::System);
        assert_eq!(title_bar_press(Desktop::Windows, 2), Press::System);
    }

    #[test]
    fn the_shadow_band_grips_edges_and_corners() {
        let free = Tiling::default();
        assert_eq!(
            resize_edge(at(400.0, 3.0), SIZE, free),
            Some(ResizeEdge::Top)
        );
        assert_eq!(
            resize_edge(at(400.0, 597.0), SIZE, free),
            Some(ResizeEdge::Bottom)
        );
        assert_eq!(
            resize_edge(at(3.0, 300.0), SIZE, free),
            Some(ResizeEdge::Left)
        );
        assert_eq!(
            resize_edge(at(797.0, 300.0), SIZE, free),
            Some(ResizeEdge::Right)
        );
        assert_eq!(
            resize_edge(at(3.0, 3.0), SIZE, free),
            Some(ResizeEdge::TopLeft)
        );
        // A corner grip reaches past the band along the edge.
        assert_eq!(
            resize_edge(at(15.0, 4.0), SIZE, free),
            Some(ResizeEdge::TopLeft)
        );
        assert_eq!(
            resize_edge(at(796.0, 590.0), SIZE, free),
            Some(ResizeEdge::BottomRight)
        );
    }

    #[test]
    fn the_content_never_grips() {
        let free = Tiling::default();
        assert_eq!(resize_edge(at(400.0, 300.0), SIZE, free), None);
        assert_eq!(resize_edge(at(10.0, 10.0), SIZE, free), None);
        assert_eq!(resize_edge(at(15.0, 300.0), SIZE, free), None);
    }

    #[test]
    fn tiled_edges_have_no_grip() {
        let left_half = Tiling {
            top: true,
            bottom: true,
            left: true,
            right: false,
        };
        assert_eq!(resize_edge(at(3.0, 300.0), SIZE, left_half), None);
        assert_eq!(resize_edge(at(400.0, 3.0), SIZE, left_half), None);
        assert_eq!(
            resize_edge(at(797.0, 300.0), SIZE, left_half),
            Some(ResizeEdge::Right)
        );
        assert_eq!(
            resize_edge(at(797.0, 3.0), SIZE, left_half),
            Some(ResizeEdge::Right)
        );
        assert_eq!(resize_edge(at(400.0, 300.0), SIZE, Tiling::tiled()), None);
    }
}
