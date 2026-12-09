//! Geometry and timing from edge-toolbar.css at e3b820b7. CSS pixels are
//! logical points; do not round the half-point values on a Retina display.
//! Colors are not taken from it: the edge follows the app theme (see Colors).
use crate::palette as p;
use gpui::{BoxShadow, Rgba};

use super::model::ListHeader;

/// Metal Apple-family devices support 16K two-dimensional texture allocations.
/// This caps the ordinary CSS root-record tiler, independently of capture size.
#[cfg(target_os = "macos")]
pub const CSS_ROOT_TEXTURE_LIMIT: i32 = 16_384;

pub const DOCK_WIDTH: f32 = 34.0;
pub const DOCK_GAP: f32 = 7.5;
pub const DOCK_EDGE: f32 = 8.0;
pub const TAB_WIDTH: f32 = 12.5;
pub const DOT_PITCH: f32 = 15.0;
pub const TILE_SLOT: f32 = 32.0;
pub const TILE_GAP: f32 = 2.0;
pub const TILE_SIZE: f32 = 28.0;
pub const TILE_RADIUS: f32 = 14.0;
pub const TILE_ICON: f32 = 18.0;
pub const CARD_GAP: f32 = 23.5;
pub const SIDE_PANEL_WIDTH: f32 = 580.0;
/// Session cards read at the same width as a file opened beside them, wider
/// than the reference toolbar's 390 px panel.
pub const SESSION_CARD_WIDTH: f32 = SIDE_PANEL_WIDTH;
pub const SIDE_PANEL_GAP: f32 = 8.0;
pub const FRAME_SHADOW_ROOM: f32 = 16.0;

/// Keep the ordinary edge raster bounded; reserve viewer space only while open.
/// Only platforms with an edge window docking layer size one.
#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub fn edge_frame_width(screen: f32, panel_open: bool, card_width: f32, panel_width: f32) -> f32 {
    let closed = screen.min(950.0);
    if !panel_open {
        return closed;
    }
    let required = DOCK_EDGE
        + DOCK_WIDTH
        + CARD_GAP
        + card_width
        + SIDE_PANEL_GAP
        + panel_width
        + FRAME_SHADOW_ROOM;
    required.max(closed).min(screen)
}
pub const LIST_WIDTH: f32 = 343.0;
/// The session list scrolls past this height; the panel never outgrows it.
pub const LIST_MAX_HEIGHT: f32 = 780.0;
pub const SETTINGS_WIDTH: f32 = 300.0;
/// The session list's customize popover, as wide as the left panel's menu.
pub const CUSTOMIZE_WIDTH: f32 = 232.0;
pub const CUSTOMIZE_BUTTON_SIZE: f32 = 24.0;
pub const LIST_NEW_SIZE: f32 = 20.0;
pub const LIST_MIC_SIZE: f32 = 20.0;
pub const LIST_ROW_HEIGHT: f32 = 32.0;
pub const LIST_ROW_TRACKING: f32 = -0.06;
/// Space between two items of the session list.
pub const LIST_ROW_GAP: f32 = 1.0;
/// Height of a caption heading (Pinned, Chats, a status/date/place group).
pub const LIST_CAPTION_HEIGHT: f32 = 22.0;
/// Height of the "Show N more" row under a folded section.
pub const LIST_FOLD_HEIGHT: f32 = 28.0;
/// Space above every section heading but the first, in CSS pixels.
pub const LIST_SECTION_GAP: f32 = 7.8;
pub const LIST_PAD_TOP: f32 = 11.5;
pub const LIST_PAD_BOTTOM: f32 = 9.5;
/// Space inside a row before its leading slot.
pub const LIST_ROW_PAD_X: f32 = 8.0;
/// Width of a row's leading slot (its status marker or icon).
pub const LIST_ROW_LEAD: f32 = 16.0;
/// Space between the leading slot and the title.
pub const LIST_ROW_LEAD_GAP: f32 = 6.0;
/// How far a delegated session's row steps in under the session that
/// delegated it: its leading slot sits under its delegator's title, as on the
/// left panel.
pub const LIST_NEST_STEP: f32 = LIST_ROW_LEAD + LIST_ROW_LEAD_GAP;
/// The relation line's spine, from a row's left edge: in the list's gutter,
/// as far from the panel's inner edge as on the left panel.
pub const LIST_CONNECTOR_SPINE_X: f32 = -4.0;

/// Where the leading slot of a row nested `depth` levels starts, from the
/// row's own left edge.
pub fn list_lead_x(depth: usize) -> f32 {
    LIST_ROW_PAD_X + depth as f32 * LIST_NEST_STEP
}
pub const PANEL_RADIUS: f32 = 16.0;
pub const PREVIEW_SPIN_SIZE: f32 = 12.0;
pub const PREVIEW_SPIN_BORDER: f32 = 1.5;

// ── Colors ──────────────────────────────────────────────────────────────────
// The edge follows the app theme. Each color is a role over the shared
// semantic palette; the edge owns no color values of its own.

/// Capsules, panels, hints, notices and the talk bar.
pub fn surface() -> Rgba {
    p::floating_surface()
}
/// Hovered rows and buttons, menu groups and input fields on a surface.
pub fn raised() -> Rgba {
    p::floating_control()
}
/// Hovered toolbar buttons and session tiles.
pub fn hovered() -> Rgba {
    p::floating_hover()
}
/// The selected row of a group, segment or key cap on a raised control.
pub fn selected() -> Rgba {
    p::floating_selected()
}
pub fn ink() -> Rgba {
    p::text()
}
pub fn secondary_ink() -> Rgba {
    p::muted()
}
/// Group headings, hints and inactive glyphs.
pub fn quiet_ink() -> Rgba {
    p::quiet_text()
}
/// Toolbar glyphs and session icons.
pub fn tool_ink() -> Rgba {
    p::tree_text()
}
pub fn hairline() -> Rgba {
    p::card_border()
}
pub fn running() -> Rgba {
    p::blue()
}
pub fn waiting() -> Rgba {
    p::warning()
}
/// The low point of the waiting dot's breathing: half faded into the surface.
pub fn waiting_dim() -> Rgba {
    mix(waiting(), surface(), 0.5)
}
pub fn done() -> Rgba {
    p::added()
}
pub fn with_alpha(color: Rgba, alpha: f32) -> Rgba {
    Rgba {
        a: color.a * alpha,
        ..color
    }
}
/// Outline and drop shadow of an edge surface; `panel` adds the deep shadow.
pub fn shadows(panel: bool) -> Vec<BoxShadow> {
    p::floating_shadows(panel)
}
/// The toolbar capsule morphs between the collapsed tab (`morph` 0) and the
/// open toolbar (1). Its drop shadows grow with the morph, but the 1px outline
/// stays: a dark tab on a dark window has nothing else to separate it.
pub fn capsule_shadows(morph: f32) -> Vec<BoxShadow> {
    shadows(false)
        .into_iter()
        .map(|mut shadow| {
            if shadow.inset || shadow.spread_radius == gpui::px(0.0) {
                shadow.color.a *= morph;
                shadow.offset *= morph;
                shadow.blur_radius *= morph;
            }
            shadow
        })
        .collect()
}

/// An accelerated flare is painted in its own layer, outside the capsule source.
pub fn flare_in_capsule_record(opacity: f32, accelerated: bool) -> bool {
    opacity == 1.0 && !accelerated
}

/// Blink truncates used lengths to 1/64 of its zoomed layout pixel. In
/// the scale-2 reference this is 1/128 CSS px, including negative lengths.
pub fn css_px(value: f32, scale: f32) -> f32 {
    let units = scale * 64.0;
    (value * units).trunc() / units
}

/// CSS centres used layout lengths on the same subpixel grid as other offsets.
pub fn css_center(parent: f32, child: f32, scale: f32) -> f32 {
    css_px((parent - child) / 2.0, scale)
}

/// An implicit auto grid track retains its in-flow child's min-content size.
/// In particular, the 7px tab stays at the top while its slot grows from zero.
pub fn css_grid_center(parent: f32, child: f32, scale: f32) -> f32 {
    css_center(parent.max(child), child, scale)
}

/// The tile's authored 50% inset is a used LayoutUnit before its negative
/// half-size margin is added. Quantizing their difference is not equivalent
/// when the slot is shorter than the tile during growth.
pub fn css_percent_center(parent: f32, child: f32, scale: f32) -> f32 {
    css_px(parent / 2.0, scale) - child / 2.0
}

/// Chromium's legacy rgba() parser supplies an 8-bit source alpha. This
/// conversion belongs at authored endpoints, before color interpolation.
/// Element opacity and interpolated color alpha retain their float values.
pub fn legacy_alpha(opacity: f32) -> f32 {
    (opacity.clamp(0.0, 1.0) * 255.0).round() / 255.0
}
pub fn alpha(rgb: u32, opacity: f32) -> Rgba {
    raw_alpha(rgb, legacy_alpha(opacity))
}
pub fn raw_alpha(rgb: u32, opacity: f32) -> Rgba {
    Rgba {
        a: opacity,
        ..gpui::rgb(rgb)
    }
}
/// CSS interpolates sRGB components before rasterization.
pub fn mix(from: Rgba, to: Rgba, progress: f32) -> Rgba {
    Rgba {
        r: from.r + (to.r - from.r) * progress,
        g: from.g + (to.g - from.g) * progress,
        b: from.b + (to.b - from.b) * progress,
        a: from.a + (to.a - from.a) * progress,
    }
}
pub const RECEIPT_CHECK_STROKE: f32 = 2.2;
pub const MENU_HEAD_STROKE: f32 = 1.7;
pub const MENU_CHEVRON_STROKE: f32 = 2.0;

/// Includes the last All sessions slot and its separator only when needed.
pub fn capsule_height(count: usize, expanded: bool) -> f32 {
    if expanded {
        12.0 + count as f32 * TILE_SLOT
            + TILE_SLOT
            + if count > 0 {
                count as f32 * TILE_GAP + 5.0 + TILE_GAP
            } else {
                0.0
            }
    } else {
        (19.0 + count as f32 * DOT_PITCH).max(79.0)
    }
}

/// WAAPI overrides only arriving slots; CSS resumes its ordinary pitch at end.
pub fn capsule_height_with_slots(heights: &[f32], expanded: bool) -> f32 {
    if expanded {
        capsule_height(heights.len(), true) + heights.iter().sum::<f32>()
            - heights.len() as f32 * (TILE_SLOT + TILE_GAP)
    } else {
        (19.0 + heights.iter().sum::<f32>()).max(capsule_height(0, false))
    }
}

#[cfg(test)]
mod frame_width_tests {
    use super::*;

    #[test]
    fn closed_frame_retains_the_orig_cap() {
        assert_eq!(edge_frame_width(1728.0, false, 390.0, 580.0), 950.0);
        assert_eq!(edge_frame_width(800.0, false, 390.0, 580.0), 800.0);
    }

    #[test]
    fn open_frame_reserves_exact_card_viewer_gap_and_shadow_space() {
        assert_eq!(edge_frame_width(1728.0, true, 390.0, 580.0), 1059.5);
        assert_eq!(edge_frame_width(1000.0, true, 390.0, 580.0), 1000.0);
        assert_eq!(edge_frame_width(800.0, true, 390.0, 580.0), 800.0);
    }

    #[test]
    fn open_frame_never_shrinks_below_the_closed_width_or_exceeds_the_screen() {
        for screen in [320.0, 800.0, 950.0, 1000.0, 1728.0] {
            for (card, panel) in [(0.0, 0.0), (64.0, 64.0), (390.0, 580.0), (1200.0, 2000.0)] {
                let closed = edge_frame_width(screen, false, card, panel);
                let open = edge_frame_width(screen, true, card, panel);
                assert!(open >= closed);
                assert!(open <= screen);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn original_half_point_geometry_is_preserved() {
        assert_eq!((DOCK_WIDTH, DOCK_GAP, DOCK_EDGE), (34.0, 7.5, 8.0));
        assert_eq!(
            (TAB_WIDTH, DOT_PITCH, TILE_SLOT, TILE_GAP),
            (12.5, 15.0, 32.0, 2.0)
        );
        assert_eq!((TILE_SIZE, TILE_ICON), (28.0, 18.0));
        // Session tiles are circles, like their status rings and the
        // toolbar's other buttons.
        assert_eq!(TILE_RADIUS * 2.0, TILE_SIZE);
        assert_eq!(DOCK_EDGE + DOCK_WIDTH + CARD_GAP, 65.5);
        assert_eq!(
            (LIST_WIDTH, SETTINGS_WIDTH, PANEL_RADIUS),
            (343.0, 300.0, 16.0)
        );
        assert_eq!(capsule_height(0, false), 79.0);
        assert_eq!(capsule_height(4, false), 79.0);
        assert_eq!(capsule_height(5, false), 94.0);
    }
    #[test]
    fn measured_original_contract_matches_native_values() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-values.json"
        ))
        .unwrap();
        let vars = &reference["variables"];
        for (key, value) in [
            ("--edge-dock-w", DOCK_WIDTH),
            ("--edge-dock-gap", DOCK_GAP),
            ("--edge-dock-edge", DOCK_EDGE),
            ("--edge-tab-w", TAB_WIDTH),
            ("--edge-dot-pitch", DOT_PITCH),
            ("--edge-tile-slot", TILE_SLOT),
            ("--edge-card-gap", CARD_GAP),
            ("--edge-list-w", LIST_WIDTH),
            ("--edge-settings-menu-w", SETTINGS_WIDTH),
        ] {
            let css = vars[key]
                .as_str()
                .unwrap()
                .strip_suffix("px")
                .unwrap()
                .parse::<f32>()
                .unwrap();
            assert_eq!(value, css, "{key}");
        }
        assert_eq!(reference["keyframes"].as_array().unwrap().len(), 10);
    }
    #[test]
    fn session_card_reads_at_the_side_viewer_width() {
        assert_eq!(SESSION_CARD_WIDTH, SIDE_PANEL_WIDTH);
    }
    #[test]
    fn measured_list_controls_match_native_layout_constants() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-list-values.json"
        ))
        .unwrap();
        for (key, value) in [
            ("sort_button", CUSTOMIZE_BUTTON_SIZE),
            ("list_new_button", LIST_NEW_SIZE),
            ("list_mic_button", LIST_MIC_SIZE),
            ("list_row_height", LIST_ROW_HEIGHT),
            ("list_row_tracking", LIST_ROW_TRACKING),
        ] {
            let css = reference["values"][key]["value"]
                .as_str()
                .unwrap()
                .strip_suffix("px")
                .unwrap()
                .parse::<f32>()
                .unwrap();
            assert_eq!(value, css, "{key}");
        }
    }
}

/// Intrinsic height of the fixed-height rows. A GPUI scroll container's auto
/// height is its min-content height, not the CSS scroll content's height.
/// Keep the viewport large enough for the rows, up to the list's own cap, so
/// the panel and the scroll viewport inside it always have the same height.
pub fn list_height(sections: &[(&ListHeader, usize, bool)], scale: f32) -> f32 {
    let mut height = LIST_PAD_TOP + LIST_PAD_BOTTOM;
    for (index, &(header, rows, fold)) in sections.iter().enumerate() {
        if index > 0 {
            height += LIST_ROW_GAP + css_px(LIST_SECTION_GAP, scale);
        }
        height += header.height();
        if rows > 0 {
            height += rows as f32 * (LIST_ROW_HEIGHT + LIST_ROW_GAP) + header.first_row_offset();
        }
        if fold {
            height += LIST_ROW_GAP + LIST_FOLD_HEIGHT;
        }
    }
    height.clamp(46.0, LIST_MAX_HEIGHT)
}

#[cfg(test)]
mod list_tests {
    use super::*;
    use crate::edge::model::ListHeader;

    const CAPTION: ListHeader = ListHeader::Caption;
    const PROJECT: ListHeader = ListHeader::Project { badge_color: None };

    #[test]
    fn scroll_viewport_includes_every_project_and_chat_row() {
        assert_eq!(list_height(&[], 2.0), 46.0);
        assert_eq!(
            list_height(&[(&CAPTION, 3, false), (&CAPTION, 1, false)], 2.0),
            203.0 + 51.0 / 64.0
        );
        assert_eq!(list_height(&[(&CAPTION, 5, true)], 2.0), 236.0);
        assert_eq!(
            list_height(&[(&PROJECT, 3, false), (&CAPTION, 1, false)], 2.0),
            203.0 + 51.0 / 64.0 + 11.0
        );
    }

    #[test]
    fn a_project_heading_sits_one_row_pitch_above_its_first_row() {
        // Center of the heading to center of the first row, as between rows.
        let pitch = PROJECT.height() / 2.0
            + LIST_ROW_GAP
            + PROJECT.first_row_offset()
            + LIST_ROW_HEIGHT / 2.0;
        assert_eq!(pitch, LIST_ROW_HEIGHT + LIST_ROW_GAP);
    }

    #[test]
    fn a_delegated_row_starts_under_its_delegators_title() {
        let title_x = list_lead_x(0) + LIST_ROW_LEAD + LIST_ROW_LEAD_GAP;
        assert_eq!(list_lead_x(1), title_x);
    }

    #[test]
    fn panel_stops_at_the_list_viewport_cap() {
        let many = [
            (&CAPTION, 5, true),
            (&PROJECT, 5, false),
            (&PROJECT, 5, false),
            (&PROJECT, 5, false),
            (&PROJECT, 5, false),
        ];
        assert_eq!(list_height(&many, 2.0), LIST_MAX_HEIGHT);
    }
}

#[cfg(test)]
mod used_length_tests {
    use super::*;
    #[test]
    fn used_growth_lengths_match_the_actual_waapi_layout_samples() {
        let values: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-values.json"
        ))
        .unwrap();
        let contract = &values["used_length_contract"];
        let scale = contract["scale"].as_f64().unwrap() as f32;
        for row in contract["dot_growth"].as_array().unwrap() {
            for sample in row["samples"].as_array().unwrap() {
                let fraction = sample["fraction"].as_f64().unwrap();
                let value = if fraction == 1.0 {
                    row["underlying_pitch"].as_f64().unwrap()
                } else {
                    row["animated_pitch"].as_f64().unwrap()
                        * crate::edge::animation::Curve::EdgeOut.sample(fraction)
                };
                assert_eq!(
                    css_px(value as f32, scale) as f64,
                    sample["height"].as_f64().unwrap(),
                    "{} at {}",
                    row["surface"],
                    fraction
                );
            }
        }
        assert_eq!(css_px(-1.99865, 2.0), -1.9921875);
    }
}

/// Natural menu content height before CSS max-height/overflow, preserving a
/// scroll viewport instead of Taffy's automatic scroll min-content size.
pub fn menu_scroll_height(rows: usize) -> f32 {
    (rows as f32 * 30.0 + 6.0).min(320.0)
}
#[cfg(test)]
mod menu_tests {
    #[test]
    fn menu_scroll_viewport_keeps_natural_rows_and_css_cap() {
        assert_eq!(super::menu_scroll_height(1), 36.0);
        assert_eq!(super::menu_scroll_height(31), 320.0);
    }
}

#[cfg(test)]
mod color_input_tests {
    use super::*;
    #[test]
    fn authored_rgba_endpoints_match_the_measured_browser_source_bytes() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-color-inputs.json"
        ))
        .unwrap();
        for row in reference["cases"].as_array().unwrap() {
            let authored = row["authored_alpha"].as_f64().unwrap() as f32;
            let byte = row["parsed_byte_alpha"].as_u64().unwrap() as f32;
            assert_eq!(alpha(0xff0000, authored).a, byte / 255.0, "{row}");
        }
        // A measured 0→1 color interpolation at 50% and element opacity
        // both retain .5; they differ from an authored rgba(...,.5) endpoint.
        assert_eq!(raw_alpha(0xff0000, 0.5).a, 0.5);
        assert_ne!(raw_alpha(0xff0000, 0.5).a, alpha(0xff0000, 0.5).a);
    }
}

#[cfg(test)]
mod centered_slot_tests {
    #[test]
    fn growth_offsets_match_recorded_grid_and_percentage_layout() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-growth-layout.json"
        ))
        .unwrap();
        let scale = reference["display_scale"].as_f64().unwrap() as f32;
        for row in reference["rows"].as_array().unwrap() {
            let parent = row["slot_height"].as_f64().unwrap() as f32;
            let child = row["child_height"].as_f64().unwrap() as f32;
            let actual = if row["part"] == "tab" {
                super::css_grid_center(parent, child, scale)
            } else {
                super::css_percent_center(parent, child, scale)
            };
            assert_eq!(actual as f64, row["used_top"].as_f64().unwrap(), "{row}");
        }
    }

    #[test]
    fn centres_match_measured_collapsed_and_expanded_transition_frames() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-layout-contract.json"
        ))
        .unwrap();
        let scale = reference["scale"].as_f64().unwrap() as f32;
        for row in reference["centered_slots"].as_array().unwrap() {
            assert_eq!(
                super::css_center(
                    row["parent_width"].as_f64().unwrap() as f32,
                    row["child_width"].as_f64().unwrap() as f32,
                    scale,
                ) as f64,
                row["used_left"].as_f64().unwrap(),
                "{row}",
            );
        }
    }
}

#[cfg(test)]
mod settings_svg_reference_tests {
    #[test]
    fn menu_root_strokes_match_measured_css_classes() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-settings-svg.json"
        ))
        .unwrap();
        for (index, width) in [
            (0, super::MENU_HEAD_STROKE),
            (2, super::MENU_CHEVRON_STROKE),
            (4, super::RECEIPT_CHECK_STROKE),
        ] {
            assert_eq!(
                format!("{width}px"),
                reference["cases"][index]["styles"]["stroke-width"]
                    .as_str()
                    .unwrap()
            );
        }
    }
}

#[cfg(test)]
mod preview_border_reference_tests {
    #[test]
    fn all_sessions_rule_is_centered_during_the_capsule_width_transition() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-all-rule-centering.json"
        ))
        .unwrap();
        for sample in reference["samples"].as_array().unwrap() {
            assert_eq!(
                super::css_center(
                    sample["capsule_box"]["width"].as_f64().unwrap() as f32,
                    sample["rule_box"]["width"].as_f64().unwrap() as f32,
                    reference["scale"].as_f64().unwrap() as f32,
                ) as f64,
                sample["relative_left"].as_f64().unwrap(),
                "{sample}"
            );
        }
    }

    #[test]
    fn flare_source_ownership_matches_the_original_compositor() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-chrome-layer-lifetime.json"
        ))
        .unwrap();
        for sample in reference["samples"].as_array().unwrap() {
            let flare = &sample["flare"];
            let opacity = flare["opacity"].as_f64().unwrap() as f32;
            assert_eq!(
                super::flare_in_capsule_record(opacity, flare["native_active"].as_bool().unwrap()),
                opacity == 1.0 && !flare["original_independent_layer"].as_bool().unwrap(),
                "{sample}"
            );
        }
    }

    #[test]
    fn spinner_dimensions_keep_the_original_css_inner_contour() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-preview-spin-border.json"
        ))
        .unwrap();
        assert_eq!(
            super::PREVIEW_SPIN_SIZE as f64,
            reference["css_size"].as_f64().unwrap()
        );
        assert_eq!(
            super::PREVIEW_SPIN_BORDER as f64,
            reference["css_border_width"].as_f64().unwrap()
        );
        assert_eq!(
            (super::PREVIEW_SPIN_SIZE - 2.0 * super::PREVIEW_SPIN_BORDER) as f64,
            reference["native_metal_control"]["inner_physical_rect"][2]
                .as_f64()
                .unwrap()
                / reference["scale"].as_f64().unwrap()
                - reference["css_border_width"].as_f64().unwrap()
        );
    }
}

#[cfg(test)]
mod sort_slot_coordinate_reference_tests {
    #[test]
    fn sort_transitions_use_the_original_static_slot_as_the_layout_container() {
        use gpui::{css_axis_coordinates::CssAxisCoordinateMap, point, px, size, Bounds};
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-sort-slot-coordinate-frames.json"
        ))
        .unwrap();
        let values = |row: &serde_json::Value, key: &str| {
            row[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap())
                .collect::<Vec<_>>()
        };
        for row in reference["rows"].as_array().unwrap() {
            let b = values(row, "bounds");
            let bounds = Bounds::new(
                point(px(b[0] as f32), px(b[1] as f32)),
                size(px(b[2] as f32), px(b[3] as f32)),
            );
            let origin = values(row, "transform_origin");
            let scale = values(row, "scale");
            let translate = values(row, "translate");
            let container = values(row, "container_origin");
            let map = CssAxisCoordinateMap::new(
                bounds,
                point(origin[0] as f32, origin[1] as f32),
                size(scale[0], scale[1]),
                point(translate[0], translate[1]),
            )
            .unwrap()
            .with_layout_container(point(px(container[0] as f32), px(container[1] as f32)))
            .unwrap();
            let actual = map.apply_bounds(bounds);
            let expected = &row["reference"];
            for (key, value) in [
                ("x", actual.origin.x),
                ("y", actual.origin.y),
                ("width", actual.size.width),
                ("height", actual.size.height),
            ] {
                assert_eq!(
                    f64::from(f32::from(value)),
                    expected[key].as_f64().unwrap(),
                    "{} frame{} {}",
                    row["case"],
                    row["frame"],
                    key
                );
            }
        }
    }
}

#[cfg(test)]
mod theme_color_tests {
    use super::*;

    /// The edge follows the app theme, so its sources hold no color values.
    /// The capture picker is the one exception: a dark scrim and label laid
    /// over whatever is on screen, the same in both themes.
    #[test]
    fn edge_sources_take_every_color_from_the_theme() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files: Vec<_> = std::fs::read_dir(src.join("edge"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
            .collect();
        for name in [
            "edge.rs",
            "edge_chrome.rs",
            "edge_settings.rs",
            "edge_side_panel.rs",
            "edge_talk.rs",
            "session_cards.rs",
        ] {
            files.push(src.join("shell").join(name));
        }
        let mut offenders = Vec::new();
        for file in files {
            let text = std::fs::read_to_string(&file).unwrap();
            let mut code = text.split("#[cfg(test)]").next().unwrap().to_owned();
            if let Some(start) = code.find("pub fn picking_chrome(") {
                let end = start + code[start..].find("\n}\n").unwrap();
                code.replace_range(start..end, "");
            }
            for pattern in ["rgb(0x", "rgba(0x", "hex(0x", "alpha(0x", "alpha(0,"] {
                for (index, _) in code.match_indices(pattern) {
                    let line = code[..index].lines().count();
                    offenders.push(format!("{}:{line}", file.display()));
                }
            }
        }
        assert!(
            offenders.is_empty(),
            "edge colors must come from the theme: {offenders:?}"
        );
    }

    #[test]
    fn waiting_breathes_between_its_color_and_the_surface() {
        let dim = waiting_dim();
        let (from, to) = (waiting(), surface());
        for (value, (a, b)) in
            [dim.r, dim.g, dim.b]
                .into_iter()
                .zip([(from.r, to.r), (from.g, to.g), (from.b, to.b)])
        {
            assert!((value - (a + b) / 2.0).abs() < 1e-6);
        }
    }

    #[test]
    fn collapsed_tab_keeps_its_outline_while_its_shadows_fade() {
        let collapsed = capsule_shadows(0.0);
        let outline: Vec<_> = collapsed
            .iter()
            .filter(|shadow| shadow.spread_radius > gpui::px(0.0))
            .collect();
        assert_eq!(outline.len(), 1);
        assert!(outline[0].color.a > 0.0);
        for shadow in collapsed
            .iter()
            .filter(|s| s.spread_radius == gpui::px(0.0))
        {
            assert_eq!(shadow.color.a, 0.0);
        }
        let open = capsule_shadows(1.0);
        let full = shadows(false);
        assert_eq!(open.len(), full.len());
        for (a, b) in open.iter().zip(&full) {
            assert_eq!(
                (a.color, a.blur_radius, a.spread_radius),
                (b.color, b.blur_radius, b.spread_radius)
            );
        }
    }

    #[test]
    fn with_alpha_scales_the_existing_alpha() {
        let half = with_alpha(with_alpha(ink(), 0.5), 0.5);
        assert!((half.a - ink().a * 0.25).abs() < 1e-6);
    }
}
