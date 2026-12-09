//! ProjectTabsHeader at e3b820b7. Keep layout decisions shared with tests.
use gpui::prelude::*;
use gpui::{px, Rgba};

pub const BUTTON: f32 = 24.0;
pub const ICON: f32 = 14.0;
pub const RADIUS: f32 = 6.0;
pub const GAP: f32 = 4.0;
pub const CONTROL_MARGIN: f32 = 4.0;
pub const INBOX_MARGIN: f32 = 8.0;
pub const MAC_INSET: f32 = 80.0;
pub const OTHER_INSET: f32 = 8.0;
pub const RIGHT_INSET: f32 = 8.0;
pub const DRAG_HANDLE: f32 = 12.0;
/// Width of the title bar that tabs never take, so the window can always be
/// dragged even when the strip is full.
pub const DRAG_RESERVE: f32 = 80.0;
/// Gap between the last control before the lane and the first tab.
pub const LANE_GAP: f32 = 8.0;
/// Header buttons are vertically centered in the bar.
pub const BUTTON_TOP: f32 = (super::super::TOP_BAR_HEIGHT - BUTTON) / 2.0;
pub const BADGE_HEIGHT: f32 = 14.0;
pub const BADGE_OFFSET: f32 = -2.0;
pub const BADGE_PADDING: f32 = 4.0;
pub const BADGE_RING: f32 = 2.0;
pub const DISABLED_OPACITY: f32 = 0.4;
pub const TOOLTIP_DELAY: u64 = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Left,
    Search,
    Inbox,
    History,
    Spacer,
    Update,
    Agent,
    Settings,
    More,
    Right,
    Edge,
    DragHandle,
}

pub fn left_hidden(collapsed: bool, maximized: bool) -> bool {
    collapsed || maximized
}

/// The horizontal span, in title bar coordinates, that a lifted tab strip may
/// occupy: from the later of the header's free space and the pane card's left
/// edge, up to the drag reserve at the free space's right end. `None` when
/// not even one minimum-width tab fits.
pub fn tab_lane(spacer_left: f32, spacer_right: f32, card_left: f32) -> Option<(f32, f32)> {
    let left = (spacer_left + LANE_GAP).max(card_left);
    let width = spacer_right - DRAG_RESERVE - left;
    (width >= super::super::TAB_MIN_WIDTH).then_some((left, width))
}

/// Height of the rounded track that holds the title bar's tabs.
pub const TAB_TRACK_HEIGHT: f32 = 30.0;
/// Space between the track's edge and the selected pill.
pub const TAB_TRACK_INSET: f32 = 2.0;
/// Height of a tab segment and of the selected pill inside the track.
pub const TAB_SEGMENT_HEIGHT: f32 = TAB_TRACK_HEIGHT - TAB_TRACK_INSET * 2.0;
/// Widest a tab segment grows; tabs share the track up to this width.
pub const TAB_SEGMENT_MAX_WIDTH: f32 = 240.0;
/// Height of the hairline between two unselected tabs.
pub const TAB_SEPARATOR_HEIGHT: f32 = 15.0;
/// How the selected pill slides to a newly selected tab.
pub const TAB_SELECTION_MOTION: crate::motion::Motion =
    crate::motion::Motion::new(220, crate::motion::framer_spring_bounce_progress);
/// Room after the track for the new-session and pane-maximize buttons,
/// each with its leading gap.
pub const TAB_TRACK_TRAILING: f32 = (BUTTON + 2.0 + GAP) * 2.0;

/// The title bar's tab track: equal segments that share the lane up to
/// their maximum width. `content` exceeds `width` once the segments reach
/// their minimum width, and the track scrolls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TabTrack {
    pub width: f32,
    pub content: f32,
    pub segment: f32,
}

impl TabTrack {
    pub fn new(lane_width: f32, count: usize) -> Self {
        let available = (lane_width - TAB_TRACK_TRAILING).max(0.0);
        let room = available - TAB_TRACK_INSET * 2.0;
        let segment =
            (room / count.max(1) as f32).clamp(super::super::TAB_MIN_WIDTH, TAB_SEGMENT_MAX_WIDTH);
        let content = segment * count as f32 + TAB_TRACK_INSET * 2.0;
        Self {
            width: content.min(available),
            content,
            segment,
        }
    }

    /// Left edge of segment `index` in the track's content.
    pub fn segment_left(&self, index: usize) -> f32 {
        TAB_TRACK_INSET + self.segment * index as f32
    }
}

/// The hairline after segment `index` shows only between two unselected
/// tabs; the selected pill stands on its own.
pub fn tab_separator_visible(index: usize, count: usize, selected: Option<usize>) -> bool {
    index + 1 < count && selected != Some(index) && selected != Some(index + 1)
}

pub fn slots(left_hidden: bool, edge: bool) -> Vec<Slot> {
    use Slot::*;
    [
        Left, Search, Inbox, History, Spacer, Update, Agent, Settings, More, Right, Edge,
        DragHandle,
    ]
    .into_iter()
    .filter(|slot| match slot {
        Inbox => left_hidden,
        Edge => edge,
        _ => true,
    })
    .collect()
}

// The baseline's HSL tokens, rounded to sRGB bytes. Keep these local: changing
// the application palette would also change surfaces owned by other streams.
fn themed(light: u32, dark: u32) -> Rgba {
    gpui::rgb(if crate::palette::is_dark() {
        dark
    } else {
        light
    })
}
pub fn version_font() -> gpui::Font {
    let mut font = crate::palette::workspace_font();
    let mut features = font.features.0.as_ref().clone();
    features.push(("tnum".into(), 1));
    font.features = gpui::FontFeatures(std::sync::Arc::new(features));
    font
}
const TOOLTIP_TRACKING: f32 =
    ui_core::TYPOGRAPHY.default_tracking_em * ui_core::TOOLTIP_GEOMETRY.font_size;

fn tracked_line(
    label: gpui::SharedString,
    font: gpui::Font,
    size: f32,
    tracking: f32,
    window: &gpui::Window,
) -> gpui::ShapedLine {
    let mut run = window.text_style().to_run(label.len());
    run.font = font;
    let mut line = window
        .text_system()
        .shape_line(label.clone(), px(size), &[run], None);
    let mut runs = line.runs.clone();
    let mut glyph_index = 0;
    for run in &mut runs {
        let mut glyphs = std::mem::take(&mut run.glyphs).into_vec();
        for glyph in &mut glyphs {
            glyph.position.x += px(glyph_index as f32 * tracking);
            glyph_index += 1;
        }
        run.glyphs = gpui::ShapedGlyphs::from_vec(glyphs);
    }
    let layout = gpui::LineLayout {
        font_size: line.font_size,
        width: line.width + px(label.chars().count() as f32 * tracking),
        ascent: line.ascent,
        descent: line.descent,
        runs,
        len: line.len(),
    };
    *line = std::sync::Arc::new(layout);
    line
}

fn tracked_label(
    label: gpui::SharedString,
    font: gpui::Font,
    size: f32,
    tracking: f32,
    line_height: f32,
    window: &gpui::Window,
) -> gpui::AnyElement {
    let width = tracked_line(label.clone(), font.clone(), size, tracking, window).width;
    gpui::canvas(
        |_bounds, _window, _cx| {},
        move |bounds, _, window, cx| {
            // Hover colors are known during paint, after hitboxes are installed.
            let line = tracked_line(label.clone(), font.clone(), size, tracking, window);
            if let Err(error) = line.paint(
                bounds.origin,
                px(line_height),
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            ) {
                tracing::warn!(%error, "tracked titlebar text paint failed");
            }
        },
    )
    .w(width)
    .h(px(line_height))
    .flex_none()
    .into_any_element()
}

pub fn tooltip_width(label: &gpui::SharedString, window: &gpui::Window) -> f32 {
    f32::from(
        tracked_line(
            label.clone(),
            crate::palette::workspace_font(),
            ui_core::TOOLTIP_GEOMETRY.font_size,
            TOOLTIP_TRACKING,
            window,
        )
        .width,
    )
}

pub fn tooltip_label(label: gpui::SharedString, window: &gpui::Window) -> gpui::AnyElement {
    tracked_label(
        label,
        crate::palette::workspace_font(),
        ui_core::TOOLTIP_GEOMETRY.font_size,
        TOOLTIP_TRACKING,
        ui_core::TOOLTIP_GEOMETRY.line_height,
        window,
    )
}

pub fn foreground() -> Rgba {
    themed(0x17181b, 0xdfe1e5)
}
pub fn muted() -> Rgba {
    themed(0x62666e, 0xa9adb5)
}
pub fn background() -> Rgba {
    themed(0xffffff, 0x1c1d21)
}
pub fn surface() -> Rgba {
    themed(0xf1f2f5, 0x26272c)
}
/// The track behind the title bar's tabs: the bar darkened by a 5% tint.
pub fn tab_track() -> Rgba {
    tint(0.05, 0.06)
}
/// An unselected tab under the pointer, a further 5% over the track.
pub fn tab_hover() -> Rgba {
    tint(0.05, 0.06)
}
pub fn tab_separator() -> Rgba {
    tint(0.12, 0.12)
}
/// Black in the light theme and white in the dark one, at `light`/`dark` alpha.
fn tint(light: f32, dark: f32) -> Rgba {
    let dark_theme = crate::palette::is_dark();
    let channel = if dark_theme { 1.0 } else { 0.0 };
    Rgba {
        r: channel,
        g: channel,
        b: channel,
        a: if dark_theme { dark } else { light },
    }
}
/// The selected tab on the title bar: one step above the bar in both themes
/// (the card color would sink into the dark bar).
pub fn tab_pill() -> Rgba {
    themed(0xffffff, 0x3a3c43)
}
pub fn tab_pill_shadow() -> Vec<gpui::BoxShadow> {
    let shadow = |alpha: f32, y: f32, blur: f32, inset: bool| gpui::BoxShadow {
        color: gpui::hsla(0.0, 0.0, if inset { 1.0 } else { 0.0 }, alpha),
        offset: gpui::point(px(0.0), px(y)),
        blur_radius: px(blur),
        spread_radius: px(0.0),
        inset,
    };
    if crate::palette::is_dark() {
        vec![shadow(0.35, 1.5, 3.5, false), shadow(0.06, 1.0, 0.0, true)]
    } else {
        // Short enough to stay inside the track's inset.
        vec![shadow(0.15, 1.5, 3.5, false)]
    }
}
pub fn primary() -> Rgba {
    themed(0x0c6cbe, 0x4aa3ec)
}
pub fn primary_foreground() -> Rgba {
    themed(0xffffff, 0x0b1419)
}
pub fn foreground_alpha(alpha: f32) -> Rgba {
    Rgba {
        a: alpha,
        ..foreground()
    }
}
/// Radix Popper adds the arrow's height to sideOffset, so a main header
/// button's tooltip clears the arrow below the button.
pub fn tooltip_arrow_offset(edge_window: bool, top: f32, height: f32) -> f32 {
    if !edge_window && top == BUTTON_TOP && height == BUTTON {
        ui_core::TOOLTIP_GEOMETRY.arrow_height
    } else {
        0.0
    }
}

pub fn edge_tooltip_x(right: f32, width: f32, viewport: f32) -> f32 {
    (right - width).clamp(0.0, (viewport - width).max(0.0))
}
/// The switch-to-edge glyph: a window moving toward the screen side the
/// edge docks on.
pub fn to_edge_glyph(side: crate::edge::model::Side) -> &'static str {
    match side {
        crate::edge::model::Side::Left => "to-edge-left",
        crate::edge::model::Side::Right => "to-edge",
    }
}
// Precompose the reference's foreground/5 and foreground/10 over bg-muted.
// The native compositor rounds translucent channels differently (by 1 RGB
// level); these are the browser's measured solid tones on this uniform bar.
pub fn hover() -> Rgba {
    themed(0xe5e6e9, 0x2f3035)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_track_shares_the_lane_between_equal_segments() {
        let room = |count: f32| TAB_SEGMENT_MAX_WIDTH * count + TAB_TRACK_INSET * 2.0;
        // Roomy lane: segments stop at their maximum and the track hugs them.
        let track = TabTrack::new(2000.0, 3);
        assert_eq!(track.segment, TAB_SEGMENT_MAX_WIDTH);
        assert_eq!((track.width, track.content), (room(3.0), room(3.0)));
        // Narrower lane: the segments share what is left after the buttons.
        let track = TabTrack::new(600.0, 3);
        let available = 600.0 - TAB_TRACK_TRAILING;
        assert_eq!(track.width, available);
        assert_eq!(track.segment, (available - TAB_TRACK_INSET * 2.0) / 3.0);
        assert_eq!(track.segment_left(2), TAB_TRACK_INSET + track.segment * 2.0);
        // Crowded lane: minimum-width segments overflow and the track scrolls.
        let track = TabTrack::new(300.0, 6);
        assert_eq!(track.segment, super::super::super::TAB_MIN_WIDTH);
        assert_eq!(track.width, 300.0 - TAB_TRACK_TRAILING);
        assert!(track.content > track.width);
    }

    #[test]
    fn separators_show_only_between_unselected_tabs() {
        let visible = |selected| {
            (0..4)
                .map(|index| tab_separator_visible(index, 4, selected))
                .collect::<Vec<_>>()
        };
        assert_eq!(visible(Some(1)), [false, false, true, false]);
        assert_eq!(visible(Some(0)), [false, true, true, false]);
        assert_eq!(visible(None), [true, true, true, false]);
    }

    #[test]
    fn pill_fits_the_track_inset() {
        assert_eq!(TAB_SEGMENT_HEIGHT, 26.0);
        const { assert!(TAB_TRACK_HEIGHT < super::super::super::TOP_BAR_HEIGHT) };
    }

    /// A sole pane lifts its strip into the title bar; the maximize button
    /// must come along so the pane can still be maximized from the header.
    #[gpui::test]
    fn title_bar_strip_offers_pane_maximize(cx: &mut gpui::TestAppContext) {
        use crate::shell::test_host::{open_fixture_project, open_window};
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_eq!(
                shell.tab_strip_placement(),
                crate::workspace_shell::TabStripPlacement::TitleBar
            );
            let bounds = shell.painted_accessibility.laid_out_bounds();
            let button = bounds
                .iter()
                .find(|(key, _)| key.starts_with("pane.maximize:"))
                .map(|(_, rect)| *rect)
                .expect("the pane maximize button in the title bar");
            assert!(button.y + button.height <= f64::from(super::super::super::TOP_BAR_HEIGHT));
        });
    }

    /// Presses and drags the selected title-bar tab. The test window's
    /// `start_window_move` panics, so a press that also reaches the title
    /// bar's drag region underneath fails the test.
    #[gpui::test]
    fn dragging_a_title_bar_tab_never_moves_the_window(cx: &mut gpui::TestAppContext) {
        use crate::shell::test_host::{open_fixture_project, open_window};
        use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
        let clock = std::rc::Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut window_cx) = open_window(clock, Default::default(), cx);
        let cx = &mut window_cx;
        open_fixture_project(&shell, cx);
        let center = cx.update(|_, cx| {
            let shell = shell.read(cx);
            assert_eq!(
                shell.tab_strip_placement(),
                crate::workspace_shell::TabStripPlacement::TitleBar
            );
            let tab = shell.active_surface_tab().expect("the Home tab").id;
            let rect =
                shell.painted_accessibility.laid_out_bounds()[&format!("tab.activate:{tab}")];
            assert!(rect.y + rect.height <= f64::from(super::super::super::TOP_BAR_HEIGHT));
            gpui::point(
                px((rect.x + rect.width / 2.0) as f32),
                px((rect.y + rect.height / 2.0) as f32),
            )
        });
        let moved = gpui::point(center.x + px(40.0), center.y);
        cx.update(|window, cx| {
            for event in [
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: center,
                    pressed_button: None,
                    modifiers: Default::default(),
                }),
                PlatformInput::MouseDown(MouseDownEvent {
                    position: center,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: moved,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Default::default(),
                }),
                PlatformInput::MouseUp(MouseUpEvent {
                    position: moved,
                    button: MouseButton::Left,
                    click_count: 1,
                    ..Default::default()
                }),
            ] {
                window.dispatch_event(event, cx);
            }
        });
        cx.run_until_parked();
    }
    #[test]
    fn header_order_is_the_reference_order_including_last_edge_entry() {
        use Slot::*;
        assert_eq!(
            slots(true, true),
            vec![
                Left, Search, Inbox, History, Spacer, Update, Agent, Settings, More, Right, Edge,
                DragHandle
            ]
        );
    }
    #[test]
    fn header_visibility_covers_all_dock_and_maximized_states() {
        for collapsed in [false, true] {
            for maximized in [false, true] {
                for edge in [false, true] {
                    let slots = slots(left_hidden(collapsed, maximized), edge);
                    assert_eq!(slots.contains(&Slot::Inbox), collapsed || maximized);
                    assert_eq!(slots.contains(&Slot::Edge), edge);
                    assert_eq!(slots.first(), Some(&Slot::Left));
                    assert_eq!(slots.last(), Some(&Slot::DragHandle));
                }
            }
        }
    }
    #[test]
    fn header_geometry_is_in_logical_pixels() {
        assert_eq!((BUTTON, ICON, RADIUS, GAP), (24.0, 14.0, 6.0, 4.0));
        assert_eq!(
            (MAC_INSET, OTHER_INSET, RIGHT_INSET, DRAG_HANDLE),
            (80.0, 8.0, 8.0, 12.0)
        );
        assert_eq!(
            (
                CONTROL_MARGIN,
                INBOX_MARGIN,
                DISABLED_OPACITY,
                TOOLTIP_DELAY
            ),
            (4.0, 8.0, 0.4, 120)
        );
        assert_eq!(
            (BADGE_HEIGHT, BADGE_OFFSET, BADGE_PADDING, BADGE_RING),
            (14.0, -2.0, 4.0, 2.0)
        );
        assert_eq!(super::super::TOP_BAR_HEIGHT, 40.0);
        assert_eq!(BUTTON_TOP, 8.0);
        // No row gap inside the history group. Inbox occupies 40px plus the
        // header's additional 4px gap when it is mounted.
        let history_x = |hidden| {
            MAC_INSET
                + CONTROL_MARGIN
                + BUTTON
                + GAP
                + if hidden {
                    BUTTON + INBOX_MARGIN * 2.0 + GAP
                } else {
                    0.0
                }
                + CONTROL_MARGIN
        };
        assert_eq!(history_x(false), 116.0);
        assert_eq!(history_x(true), 160.0);
    }
    #[test]
    fn version_text_uses_tabular_numbers_and_tooltips_keep_reference_tracking() {
        assert!(version_font()
            .features
            .0
            .iter()
            .any(|(tag, value)| tag == "tnum" && *value == 1));
        assert!((TOOLTIP_TRACKING + 0.066).abs() < 0.000_001);
    }
    #[test]
    fn titlebar_tooltip_reserves_the_arrow_outside_its_side_offset() {
        assert_eq!(
            BUTTON_TOP
                + BUTTON
                + ui_core::TOOLTIP_GEOMETRY.side_offset
                + tooltip_arrow_offset(false, BUTTON_TOP, BUTTON),
            44.0
        );
        assert_eq!(tooltip_arrow_offset(true, BUTTON_TOP, BUTTON), 0.0);
        assert_eq!(tooltip_arrow_offset(false, 40.0, BUTTON), 0.0);
    }
    #[test]
    fn tab_lane_starts_at_the_card_edge_and_keeps_the_drag_reserve() {
        // Left dock open: the card edge is right of the header controls.
        assert_eq!(tab_lane(170.0, 1000.0, 244.0), Some((244.0, 676.0)));
        // Left dock collapsed: the lane starts after the controls.
        assert_eq!(tab_lane(200.0, 1000.0, 6.0), Some((208.0, 712.0)));
        // A window too narrow for one tab gets no lane.
        assert_eq!(tab_lane(200.0, 380.0, 6.0), None);
    }
    #[test]
    fn edge_tooltip_aligns_end_and_clamps_to_viewport() {
        assert_eq!(edge_tooltip_x(1100.0, 150.0, 1200.0), 950.0);
        assert_eq!(edge_tooltip_x(100.0, 150.0, 1200.0), 0.0);
    }
    #[test]
    fn to_edge_glyph_preserves_reference_geometry() {
        let svg = include_str!("../../../../../apps/desktop/assets/icons/to-edge.svg");
        for shape in [
            "x=\"2.5\"",
            "width=\"12.5\"",
            "M8.5 12h9.5",
            "m15 9 3 3-3 3",
            "M21.5 7.5v9",
        ] {
            assert!(svg.contains(shape));
        }
    }
    #[test]
    fn to_edge_glyph_points_at_the_docked_side() {
        use crate::edge::model::Side;
        assert_eq!(to_edge_glyph(Side::Right), "to-edge");
        assert_eq!(to_edge_glyph(Side::Left), "to-edge-left");
        // The left glyph mirrors the right one across the 24px box.
        let svg = include_str!("../../../../../apps/desktop/assets/icons/to-edge-left.svg");
        for shape in [
            "x=\"9\"",
            "width=\"12.5\"",
            "M15.5 12h-9.5",
            "m9 9-3 3 3 3",
            "M2.5 7.5v9",
        ] {
            assert!(svg.contains(shape));
        }
    }
}
