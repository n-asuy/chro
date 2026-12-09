//! Where the shared session preview panel opens relative to what was hovered.

/// Gap between a text anchor and the panel.
const ANCHOR_GAP: f32 = 8.0;
/// The panel keeps this far from every window edge.
const VIEWPORT_MARGIN: f32 = 12.0;
/// Tallest the panel gets.
const PANEL_MAX_HEIGHT: f32 = 460.0;
/// Smallest height the panel is squeezed to in a short window.
const PANEL_MIN_HEIGHT: f32 = 180.0;
/// A panel stays below its text unless the room there is this short and the
/// room above is larger.
const MIN_ROOM_BELOW: f32 = 240.0;

/// What the panel hangs off, in window coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) enum SessionPreviewAnchor {
    /// A session row in a list. The panel opens beside the list, level with
    /// `top`.
    Row { top: f32 },
    /// A session reference in running text. The panel opens under the text,
    /// where opening beside it would cover the sentence being read.
    Text { left: f32, top: f32, bottom: f32 },
}

/// Which edge pins the panel. A panel opened above its anchor is pinned by its
/// bottom edge, since its height is not known until it renders.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) enum SessionPreviewEdge {
    /// Distance from the window's top to the panel's top.
    Top(f32),
    /// Distance from the window's bottom to the panel's bottom.
    Bottom(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) struct SessionPreviewPosition {
    pub(in crate::shell) left: f32,
    pub(in crate::shell) edge: SessionPreviewEdge,
    pub(in crate::shell) max_height: f32,
}

/// The window the panel lives in, and the right edge of the session list a row
/// panel opens beside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::shell) struct SessionPreviewBounds {
    pub(in crate::shell) width: f32,
    pub(in crate::shell) height: f32,
    pub(in crate::shell) list_right: f32,
}

pub(in crate::shell) fn session_preview_position(
    anchor: SessionPreviewAnchor,
    panel_width: f32,
    bounds: SessionPreviewBounds,
) -> SessionPreviewPosition {
    let max_height =
        PANEL_MAX_HEIGHT.min((bounds.height - VIEWPORT_MARGIN * 2.0).max(PANEL_MIN_HEIGHT));
    match anchor {
        SessionPreviewAnchor::Row { top } => {
            let beside = bounds.list_right + ANCHOR_GAP;
            let fits_beside = beside + panel_width + VIEWPORT_MARGIN <= bounds.width;
            SessionPreviewPosition {
                left: if fits_beside { beside } else { VIEWPORT_MARGIN },
                edge: SessionPreviewEdge::Top(
                    top.min(bounds.height - max_height - VIEWPORT_MARGIN)
                        .max(VIEWPORT_MARGIN),
                ),
                max_height,
            }
        }
        SessionPreviewAnchor::Text { left, top, bottom } => {
            let left = left
                .min(bounds.width - VIEWPORT_MARGIN - panel_width)
                .max(VIEWPORT_MARGIN);
            let below = bottom + ANCHOR_GAP;
            let room_below = bounds.height - VIEWPORT_MARGIN - below;
            let room_above = top - ANCHOR_GAP - VIEWPORT_MARGIN;
            if room_below >= MIN_ROOM_BELOW || room_below >= room_above {
                SessionPreviewPosition {
                    left,
                    edge: SessionPreviewEdge::Top(below),
                    max_height: max_height.min(room_below),
                }
            } else {
                SessionPreviewPosition {
                    left,
                    edge: SessionPreviewEdge::Bottom(bounds.height - top + ANCHOR_GAP),
                    max_height: max_height.min(room_above),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: SessionPreviewBounds = SessionPreviewBounds {
        width: 1200.0,
        height: 800.0,
        list_right: 240.0,
    };

    fn below_text(left: f32, top: f32) -> SessionPreviewAnchor {
        SessionPreviewAnchor::Text {
            left,
            top,
            bottom: top + 18.0,
        }
    }

    #[test]
    fn a_rows_panel_opens_beside_the_list() {
        let position =
            session_preview_position(SessionPreviewAnchor::Row { top: 100.0 }, 460.0, WINDOW);

        assert_eq!(position.left, 248.0);
        assert_eq!(position.edge, SessionPreviewEdge::Top(100.0));
        assert_eq!(position.max_height, 460.0);
    }

    #[test]
    fn a_rows_panel_stays_inside_the_window() {
        let position =
            session_preview_position(SessionPreviewAnchor::Row { top: 700.0 }, 460.0, WINDOW);
        assert_eq!(position.edge, SessionPreviewEdge::Top(800.0 - 460.0 - 12.0));

        let narrow = SessionPreviewBounds {
            width: 600.0,
            ..WINDOW
        };
        let position =
            session_preview_position(SessionPreviewAnchor::Row { top: 100.0 }, 460.0, narrow);
        assert_eq!(position.left, 12.0);
    }

    #[test]
    fn an_inline_references_panel_opens_below_the_text_not_over_it() {
        let position = session_preview_position(below_text(500.0, 100.0), 460.0, WINDOW);

        assert_eq!(position.left, 500.0);
        assert_eq!(position.edge, SessionPreviewEdge::Top(126.0));
    }

    #[test]
    fn an_inline_references_panel_opens_above_near_the_bottom_of_the_window() {
        let position = session_preview_position(below_text(900.0, 700.0), 460.0, WINDOW);

        // Pinned by its bottom edge just above the text, inside the window.
        assert_eq!(
            position.edge,
            SessionPreviewEdge::Bottom(800.0 - 700.0 + 8.0)
        );
        assert_eq!(position.left, 1200.0 - 12.0 - 460.0);
    }

    #[test]
    fn a_panel_below_the_text_fits_the_room_it_has() {
        let position = session_preview_position(below_text(100.0, 450.0), 460.0, WINDOW);

        assert_eq!(position.edge, SessionPreviewEdge::Top(476.0));
        assert_eq!(position.max_height, 800.0 - 12.0 - 476.0);
    }

    #[test]
    fn a_panel_above_the_text_fits_the_room_it_has() {
        let short = SessionPreviewBounds {
            height: 400.0,
            ..WINDOW
        };
        let position = session_preview_position(below_text(100.0, 300.0), 460.0, short);

        assert_eq!(position.edge, SessionPreviewEdge::Bottom(108.0));
        assert_eq!(position.max_height, 300.0 - 8.0 - 12.0);
    }

    #[test]
    fn a_short_room_below_with_less_room_above_still_opens_below() {
        let short = SessionPreviewBounds {
            height: 300.0,
            ..WINDOW
        };
        let position = session_preview_position(below_text(100.0, 80.0), 460.0, short);

        assert_eq!(position.edge, SessionPreviewEdge::Top(106.0));
    }
}
