//! Edge-only drawing primitives; these are also used by the regular live UI.
use super::{model::Status, style};
use crate::motion::ambient::{spin, PaintTimeline};
use gpui::prelude::*;
use gpui::{div, px, svg, AnyElement};

/// CSS animations ease separately between 0%, 50%, and 100%.
pub fn breathe(elapsed_ms: f64, minimum: f32) -> f32 {
    let phase = elapsed_ms.rem_euclid(1800.0) / 1800.0;
    let segment = if phase <= 0.5 {
        phase * 2.0
    } else {
        (1.0 - phase) * 2.0
    };
    (1.0 + (minimum as f64 - 1.0) * crate::edge::animation::Curve::EaseInOut.sample(segment)) as f32
}

/// Preserve the original SVG circle and stroke geometry through the ordinary
/// native vector path. A centerline distance shader has different edge coverage.
pub fn ring_raster_viewport(tab: bool) -> gpui::Bounds<gpui::Pixels> {
    if tab {
        // Original SVG: center 3.5, radius 2.9, stroke 1.25. Blink's
        // enclosing stroke visual rect is [-1,-1,8,8], a 9x9 record.
        let radius = 2.9_f32 + 1.25 / 2.;
        let start = (3.5 - radius).floor();
        let end = (3.5 + radius).ceil();
        gpui::Bounds::new(
            gpui::point(px(start), px(start)),
            gpui::size(px(end - start), px(end - start)),
        )
    } else {
        gpui::Bounds::new(gpui::Point::default(), gpui::size(px(30.), px(30.)))
    }
}

/// Accelerated CSS flare opacity keeps its own6px authored background box.
/// A conservative SVG ink bound includes padding and cannot stand in for it.
pub fn flare_raster_viewport() -> gpui::Bounds<gpui::Pixels> {
    gpui::Bounds::new(gpui::Point::default(), gpui::size(px(6.), px(6.)))
}

/// Original tile records include the 30px state ring except for idle tiles.
pub fn tile_raster_viewport(status: Status) -> gpui::Bounds<gpui::Pixels> {
    if status == Status::Idle {
        gpui::Bounds::new(
            gpui::Point::default(),
            gpui::size(px(style::TILE_SIZE), px(style::TILE_SIZE)),
        )
    } else {
        gpui::Bounds::new(
            gpui::point(px(-1.0), px(-1.0)),
            gpui::size(px(30.0), px(30.0)),
        )
    }
}

/// The animated status SVG owns its authored 10px viewport, including at a
/// zero-degree rotation. An inferred SVG ink bound adds stroke padding and
/// can be mistaken for an unpromoted inline opacity record.
pub fn status_spinner_raster_viewport() -> gpui::Bounds<gpui::Pixels> {
    gpui::Bounds::new(gpui::Point::default(), gpui::size(px(10.), px(10.)))
}

// Authored .edge-ring rotate is independent of the circle's animation.
// Preserve it even for a complete circle: the accelerated raster's phase and
// transparent backing are rotated too. Tabs have no authored base rotation.
fn ring_base_rotation(tab: bool) -> f64 {
    if tab {
        0.0
    } else {
        -90.0
    }
}

/// The waiting/running tile paint is overlap-promoted by its independently
/// accelerated ring. Finished and idle tile paint shares the following chunk.
pub fn tile_ring_record_promoted(status: Status) -> bool {
    matches!(status, Status::Waiting | Status::Running)
}

fn animated_ring(ink: impl IntoElement, tab: bool) -> gpui::Transformed {
    gpui::transformed(ink)
        .css_axis_coordinates()
        .composited_always()
        .pixel_snap_origin()
        .raster_viewports(vec![ring_raster_viewport(tab)])
}

fn circle_ring(
    size: f32,
    tab: bool,
    color: gpui::Rgba,
    opacity: f32,
    animated: bool,
) -> AnyElement {
    let ink = svg()
        .pixel_snap()
        .raster_at_device_scale()
        .overflow_visible()
        .absolute()
        .inset_0()
        .size(px(size))
        .path(if tab {
            "icons/edge/tab-ring.svg"
        } else {
            "icons/edge/tile-ring.svg"
        })
        .text_color(color);
    // CSS animates circle opacity inside the SVG's authored rotation.
    // Keeping opacity outside the rotated raster adds a second, fractional
    // 42x43 backing while closing, instead of the circle's 42x42 source.
    let ink = div().relative().size(px(size)).opacity(opacity).child(ink);
    if animated {
        animated_ring(ink, tab)
            .rotate_degrees(ring_base_rotation(tab))
            .into_any_element()
    } else if !tab {
        gpui::transformed(ink)
            .css_axis_coordinates()
            .pixel_snap_origin()
            .rotate_uncomposited_degrees(ring_base_rotation(tab))
            .into_any_element()
    } else {
        ink.into_any_element()
    }
}

pub fn retained_ring(status: Status, tab: bool, timeline: PaintTimeline) -> AnyElement {
    if status != Status::Waiting || !timeline.is_running() {
        return ring(status, tab, timeline);
    }
    let size = if tab { 7.0 } else { 30.0 };
    let glyph = svg()
        .pixel_snap()
        .raster_at_device_scale()
        .overflow_visible()
        .absolute()
        .inset_0()
        .size(px(size))
        .path(if tab {
            "icons/edge/tab-ring.svg"
        } else {
            "icons/edge/tile-ring.svg"
        })
        .text_color(style::waiting());
    let glyph = crate::motion::ambient::svg_elapsed(
        ("edge-waiting-opacity", u64::from(tab)),
        glyph,
        std::time::Duration::from_millis(1800),
        std::time::Duration::from_secs_f64(timeline.sampled_ms().rem_euclid(1800.0) / 1000.0),
        move |glyph, phase| {
            glyph.opacity(breathe(phase as f64 * 1800., if tab { 0.4 } else { 0.45 }))
        },
    );
    // Keep the same CSS compositing boundary, source viewport and authored
    // rotation. Only the innermost SVG opacity is sampled by retained paint.
    let ink = div().relative().size(px(size)).child(glyph);
    div()
        .pixel_snap_border()
        .absolute()
        .size(px(size))
        .when(!tab, |root| root.left(px(-1.0)).top(px(-1.0)))
        .child(
            animated_ring(ink, tab)
                .rotate_degrees(ring_base_rotation(tab))
                .into_any_element(),
        )
        .into_any_element()
}

/// The ring for `status`. A running orbit turns on retained paint while
/// `timeline` runs; other states are static at its sampled time.
pub fn ring(status: Status, tab: bool, timeline: PaintTimeline) -> AnyElement {
    let size = if tab { 7.0 } else { 30.0 };
    let mut root = div().pixel_snap_border().absolute().size(px(size));
    let arc = if tab { "tab-arc" } else { "tile-arc" };
    if !tab {
        root = root.left(px(-1.0)).top(px(-1.0));
    }
    if status == Status::Running {
        root = root
            .child(circle_ring(
                size,
                tab,
                style::with_alpha(style::running(), if tab { 0.22 } else { 0.18 }),
                1.0,
                false,
            ))
            .child(
                spin(
                    animated_ring(
                        svg()
                            .pixel_snap()
                            .raster_at_device_scale()
                            .overflow_visible()
                            .absolute()
                            .inset_0()
                            .path(format!("icons/edge/{arc}.svg"))
                            .size(px(size))
                            .text_color(style::running()),
                        tab,
                    ),
                    timeline,
                    super::animation::ms("ring-orbit"),
                    ring_base_rotation(tab),
                )
                .into_any_element(),
            );
    } else if tab || status != Status::Idle {
        let (color, opacity) = match status {
            Status::Waiting => (
                style::waiting(),
                breathe(timeline.sampled_ms(), if tab { 0.4 } else { 0.45 }),
            ),
            Status::Done => (style::done(), 1.0),
            _ => (style::with_alpha(style::tool_ink(), 0.24), 1.0),
        };
        root = root.child(circle_ring(
            size,
            tab,
            color,
            opacity,
            status == Status::Waiting,
        ));
    }
    root.into_any_element()
}

pub fn status_dot(status: Status, index: usize, state: &super::State, id: &str) -> AnyElement {
    use super::animation::{Curve, Timing};
    let paint_clock = state.paint_clock();
    state.animate(|store| {
        let key = format!("finite/row/{id}/status");
        let flashing = state.flashes.get(id);
        let scale_target = if status == Status::Running {
            0.0
        } else if status == Status::Done && flashing.is_some() {
            1.35
        } else {
            1.0
        };
        let scale = store.transition_precise(
            &format!("{key}/scale"),
            scale_target,
            scale_target,
            Timing::new("dot-scale", Curve::Spring),
        );
        // A static CSS scale is painted into the containing record. Only an
        // active transform transition promotes this filled dot to its own source.
        let scale_active = store.transition_active(&format!("{key}/scale"));
        let breathe_key = format!("cycle/row/{id}/breathe");
        let tint_active = |store: &super::animation::Store| {
            (0..3).any(|index| store.transition_active(&format!("{key}/color/{index}")))
        };
        if status != Status::Waiting && !store.paused && !tint_active(store) {
            if let Some(age) = store.mounted_age(&breathe_key) {
                let phase = age.rem_euclid(super::animation::ms("breathe"))
                    / super::animation::ms("breathe");
                let current = style::mix(
                    style::waiting(),
                    style::waiting_dim(),
                    1.0 - super::animation::breathe(phase, 0.0),
                );
                for (index, value) in [current.r, current.g, current.b].into_iter().enumerate() {
                    store.animated_value(&format!("{key}/color/{index}"), value as f64);
                }
            }
        }
        let target = match status {
            Status::Waiting => style::waiting(),
            Status::Idle => style::quiet_ink(),
            _ => style::done(),
        };
        let mut channels = [target.r, target.g, target.b];
        for (index, channel) in channels.iter_mut().enumerate() {
            *channel = store.transition(
                &format!("{key}/color/{index}"),
                *channel as f64,
                *channel as f64,
                Timing::new("dot-tint", Curve::Ease),
            );
        }
        let mut color = gpui::Rgba {
            r: channels[0],
            g: channels[1],
            b: channels[2],
            a: 1.0,
        };
        if status == Status::Waiting {
            let phase = store.cycle(&breathe_key, "waiting", "breathe");
            // CSS transitions outrank CSS animations on the same property. Once
            // the tint transition ends, the still-running breathe animation wins.
            if !tint_active(store) {
                color = style::mix(
                    style::waiting(),
                    style::waiting_dim(),
                    1.0 - super::animation::breathe(phase, 0.0),
                );
                for (index, value) in [color.r, color.g, color.b].into_iter().enumerate() {
                    store.animated_value(&format!("{key}/color/{index}"), value as f64);
                }
            }
        }
        let spinner_opacity = store.transition(
            &format!("{key}/spinner/opacity"),
            if status == Status::Running { 1.0 } else { 0.0 },
            if status == Status::Running { 1.0 } else { 0.0 },
            Timing::new("spinner-fade", Curve::Ease),
        );
        let spinner_scale = store.transition_precise(
            &format!("{key}/spinner/scale"),
            if status == Status::Running { 1.0 } else { 0.4 },
            if status == Status::Running { 1.0 } else { 0.4 },
            Timing::new("spinner-shrink", Curve::Ease),
        );
        // The spinner element is always present (CSS keeps the zero-opacity
        // box), so its loop keeps its phase; only a visible spinner turns,
        // on retained paint frames that do not rebuild the edge view.
        let spin_key = format!("cycle/row/{id}/spin");
        let spin_delay = -(index as f64) * super::animation::ms("spin-stagger");
        let spin_period = super::animation::ms("spin");
        let rotation = PaintTimeline::new(
            store.offscreen_cycle_with_delay(&spin_key, "mounted", "spin", spin_delay)
                * spin_period,
            paint_clock.filter(|_| spinner_opacity > 0.0),
            &state.clock,
        );
        let mut dot = div()
            .pixel_snap_border()
            .relative()
            .size(px(10.0))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(
                gpui::transformed(
                    div()
                        .pixel_snap_border()
                        .absolute()
                        .size(px(if status == Status::Idle { 7.0 } else { 9.0 }))
                        .rounded_full()
                        .bg(color),
                )
                .css_axis_coordinates()
                .when(scale_active, |view| view.composited())
                .scale(gpui::size(scale, scale)),
            )
            .child(
                gpui::transformed(
                    div()
                        .pixel_snap_border()
                        .absolute()
                        .size(px(10.0))
                        .opacity(spinner_opacity)
                        .child(spin(
                            gpui::transformed(
                                svg()
                                    .pixel_snap()
                                    .raster_at_device_scale()
                                    .overflow_visible()
                                    .path("icons/edge/status-arc.svg")
                                    .size(px(10.0))
                                    .text_color(style::running()),
                            )
                            .css_axis_coordinates()
                            .composited_always()
                            .raster_viewports(vec![status_spinner_raster_viewport()])
                            .pixel_snap_origin(),
                            rotation,
                            spin_period,
                            0.0,
                        )),
                )
                .css_axis_coordinates()
                .composited()
                .scale(gpui::size(spinner_scale, spinner_scale)),
            );
        // CSS retains the opacity-zero ::after's transformed display-item box.
        // It belongs to the containing record until a flash promotes it.
        {
            let (opacity, scale) = if let Some(at) = flashing {
                let version = at.to_string();
                let opacity = store.keyframe(
                    &format!("finite/row/{id}/halo/opacity"),
                    &version,
                    "flash-halo",
                    Curve::EdgeOut,
                    super::animation::HALO_OPACITY,
                ) as f32;
                let scale = store.keyframe_with_base(
                    &format!("finite/row/{id}/halo/scale"),
                    &version,
                    "flash-halo",
                    Curve::EdgeOut,
                    super::animation::ROW_HALO_SCALE,
                    0.6,
                );
                (opacity, scale)
            } else {
                (0.0, 0.6)
            };
            dot = dot.child(
                gpui::transformed(
                    div()
                        .pixel_snap_border()
                        .absolute()
                        .left(px(-5.0))
                        .top(px(-5.0))
                        .size(px(20.0))
                        .border_1()
                        .border_color(style::with_alpha(style::done(), 0.45))
                        .rounded_full()
                        .opacity(opacity),
                )
                .css_axis_coordinates()
                .when(flashing.is_none(), |view| view.record_paint_border_box())
                .when(flashing.is_some(), |view| view.composited())
                .scale(gpui::size(scale, scale)),
            );
        }
        dot.into_any_element()
    })
}

pub fn glyph(name: &str, size: f32) -> gpui::Svg {
    svg()
        .pixel_snap()
        .raster_at_device_scale()
        .path(format!("icons/edge/{name}.svg"))
        .size(px(size))
        .text_color(style::tool_ink())
        .flex_none()
}

/// CSS stroke-width overrides on the original SVG root, before rasterization.
pub fn glyph_with_stroke(name: &str, size: f32, width: f32) -> gpui::Svg {
    glyph(name, size).path(format!("icons/stroke/{width:.2}/edge/{name}.svg"))
}

/// Original .edge-tp-spin is a rounded CSS border with a transparent right
/// color. Its reserved inner contour differs from a stroked SVG arc.
pub fn preview_spinner() -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            let bounds = window.pixel_snapped_paint_bounds(bounds);
            let blue = style::running().into();
            window.paint_quad(
                gpui::quad(
                    bounds,
                    gpui::Corners::all(px(style::PREVIEW_SPIN_SIZE / 2.0)),
                    gpui::transparent_black(),
                    gpui::Edges::all(px(style::PREVIEW_SPIN_BORDER)),
                    blue,
                    gpui::BorderStyle::Solid,
                )
                .border_colors(gpui::Edges {
                    top: blue,
                    right: gpui::transparent_black(),
                    bottom: blue,
                    left: blue,
                }),
            );
        },
    )
    .size(px(style::PREVIEW_SPIN_SIZE))
    .flex_none()
}

/// The original dots button precedes the items subtree. Their opacity layers
/// overlap during expansion, so painter order is observable even at1RGBA unit.
pub fn more_children<T>(dots: T, items: T) -> [T; 2] {
    [dots, items]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn more_children_keep_the_original_dom_and_compositor_order() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-more-paint-order.json"
        ))
        .unwrap();
        let order = |key: &str| {
            reference[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            more_children("dots", "items").as_slice(),
            order("dom_order")
        );
        assert_eq!(
            more_children("dots", "items").as_slice(),
            order("compositor_order")
        );
    }

    #[test]
    fn accelerated_flare_sources_match_the_original_authored_viewports() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-flare-layer-viewports.json"
        ))
        .unwrap();
        let viewport = flare_raster_viewport();
        let scale = reference["device_scale"].as_f64().unwrap() as f32;
        for row in reference["rows"].as_array().unwrap() {
            assert_eq!(
                f32::from(viewport.size.width) * scale,
                row["width"].as_f64().unwrap() as f32
            );
            assert_eq!(
                f32::from(viewport.size.height) * scale,
                row["height"].as_f64().unwrap() as f32
            );
        }
    }

    #[test]
    fn status_spinner_retains_the_original_authored_source_viewport() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-status-spinner-record.json"
        ))
        .unwrap();
        let viewport = status_spinner_raster_viewport();
        let scale = reference["device_scale"].as_f64().unwrap() as f32;
        assert_eq!(f32::from(viewport.origin.x), 0.0);
        assert_eq!(f32::from(viewport.origin.y), 0.0);
        assert_eq!(
            f32::from(viewport.size.width) * scale,
            reference["source_width_device"].as_f64().unwrap() as f32
        );
        assert_eq!(
            f32::from(viewport.size.height) * scale,
            reference["source_height_device"].as_f64().unwrap() as f32
        );
    }

    #[test]
    fn accelerated_ring_records_use_the_measured_svg_visual_rects() {
        assert_eq!(
            ring_raster_viewport(true),
            gpui::Bounds::new(gpui::point(px(-1.), px(-1.)), gpui::size(px(9.), px(9.)))
        );
        assert_eq!(
            ring_raster_viewport(false),
            gpui::Bounds::new(gpui::Point::default(), gpui::size(px(30.), px(30.)))
        );
    }
    #[test]
    fn tile_paint_records_match_the_original_compositor_backings() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-tile-records.json"
        ))
        .unwrap();
        let scale = reference["device_scale"].as_f64().unwrap() as f32;
        for (index, status) in [
            Status::Waiting,
            Status::Running,
            Status::Done,
            Status::Idle,
            Status::Idle,
        ]
        .into_iter()
        .enumerate()
        {
            let bounds = tile_raster_viewport(status);
            assert_eq!(
                f32::from(bounds.size.width) * scale,
                reference["records"][index]["width"].as_f64().unwrap() as f32
            );
            assert_eq!(
                f32::from(bounds.size.height) * scale,
                reference["records"][index]["height"].as_f64().unwrap() as f32
            );
            if status != Status::Idle {
                assert_eq!(
                    f32::from(bounds.origin.x),
                    reference["ring_offset_css"][0].as_f64().unwrap() as f32
                );
                assert_eq!(
                    f32::from(bounds.origin.y),
                    reference["ring_offset_css"][1].as_f64().unwrap() as f32
                );
            }
        }
    }

    #[test]
    fn animated_ring_parents_retain_the_measured_overlap_records() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-tile-records.json"
        ))
        .unwrap();
        let observed: Vec<_> = [
            ("waiting", Status::Waiting),
            ("running", Status::Running),
            ("done", Status::Done),
            ("idle", Status::Idle),
        ]
        .into_iter()
        .filter_map(|(name, status)| tile_ring_record_promoted(status).then_some(name))
        .collect();
        let expected: Vec<_> = reference["rest_tile_overlap_statuses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        assert_eq!(observed, expected);
    }

    #[test]
    fn ring_base_rotation_matches_the_authored_css() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../testdata/20261124-edge-pixel-parity/reference-tile-records.json"
        ))
        .unwrap();
        assert_eq!(
            ring_base_rotation(false),
            reference["ring_rotate_css_deg"].as_f64().unwrap()
        );
        assert_eq!(
            ring_base_rotation(true),
            reference["tab_ring_rotate_css_deg"].as_f64().unwrap()
        );
    }

    #[test]
    fn ring_keyframes_are_css_segment_eased_and_repeat() {
        for minimum in [0.4, 0.45] {
            assert_eq!(breathe(0.0, minimum), 1.0);
            assert!((breathe(900.0, minimum) - minimum).abs() < f32::EPSILON);
            assert_eq!(breathe(1800.0, minimum), 1.0);
            assert!((breathe(450.0, minimum) - (1.0 + minimum) / 2.0).abs() < 0.00001);
            assert_eq!(breathe(450.0, minimum), breathe(1350.0, minimum));
        }
    }
}

#[cfg(test)]
mod retained_tests {
    use super::*;
    use gpui::{Context, Render, Window};
    #[test]
    fn sampling_a_ring_does_not_request_view_frames() {
        let state = super::super::test_state();
        state.animate(|store| store.begin_frame_at(1234.));
        for status in [Status::Waiting, Status::Running] {
            assert!(state.ring_timeline("session", status, true).is_running());
            assert_eq!(
                state.frame_demand(),
                gpui::FrameDemand::Idle,
                "the {status:?} ring must be owned by its retained leaf"
            );
        }
    }
    #[test]
    fn sampling_a_visible_status_spinner_does_not_request_view_frames() {
        let state = super::super::test_state();
        state.animate(|store| store.begin_frame_at(1234.));
        // Mount, then let the spinner fade in so only the cycle remains.
        status_dot(Status::Running, 0, &state, "session");
        state.animate(|store| {
            store
                .elapsed_overrides
                .insert("finite/row/session/".into(), 10_000.0);
            store.begin_frame_at(11_234.);
        });
        status_dot(Status::Running, 0, &state, "session");
        assert_eq!(state.frame_demand(), gpui::FrameDemand::Idle);
    }
    struct Root(std::rc::Rc<std::cell::Cell<usize>>, Status);
    impl Render for Root {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.0.set(self.0.get() + 1);
            let clock = crate::shell::host::ShellHost::clock(cx);
            div().size_full().child(retained_ring(
                self.1,
                true,
                PaintTimeline::new(400., Some(clock.monotonic()), &clock),
            ))
        }
    }
    #[gpui::test]
    fn ring_ticks_retain_layout_and_render(cx: &mut gpui::TestAppContext) {
        cx.update(crate::shell::host::ManualClock::install);
        for status in [Status::Waiting, Status::Running] {
            let renders = std::rc::Rc::new(std::cell::Cell::new(0));
            let (_, cx) = cx.add_window_view(|_, _| Root(renders.clone(), status));
            cx.run_until_parked();
            let before = renders.get();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(100));
            cx.run_until_parked();
            assert_eq!(
                renders.get(),
                before,
                "a {status:?} ring tick must not rebuild the view"
            );
            cx.update(|window, _| {
                assert!(
                    window.frame_statistics().retained_frames > 0,
                    "the {status:?} ring must animate through retained paint frames"
                )
            });
        }
    }
}

#[cfg(test)]
mod paused_ring_tests {
    use super::*;
    use gpui::{Context, Render, Window};
    struct Root(Status);
    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(retained_ring(self.0, true, PaintTimeline::frozen(400.)))
        }
    }
    #[gpui::test]
    fn paused_or_hidden_rings_do_not_keep_painting(cx: &mut gpui::TestAppContext) {
        for status in [Status::Waiting, Status::Running] {
            let (_, cx) = cx.add_window_view(|_, _| Root(status));
            cx.run_until_parked();
            let before = cx.update(|window, _| window.frame_statistics().frames);
            cx.executor()
                .advance_clock(std::time::Duration::from_secs(1));
            cx.run_until_parked();
            cx.update(|window, _| {
                assert_eq!(
                    window.frame_statistics().frames,
                    before,
                    "a paused/hidden {status:?} ring must keep its phase without requesting frames"
                )
            });
        }
    }
}

/// The ordinary picker and fixture driver use this same picking chrome.
pub fn picking_chrome(help: &'static str, geometry: Option<gpui::AnyElement>) -> gpui::Div {
    div()
        .pixel_snap_border()
        .absolute()
        .inset_0()
        .bg(style::alpha(0, 0.18))
        .css_letter_spacing(px(-0.096))
        .child(
            gpui::transformed(
                div()
                    .pixel_snap_border()
                    .absolute()
                    .left(gpui::relative(0.5))
                    .top(px(40.0))
                    .px(px(12.0))
                    .py(px(7.0))
                    .rounded(px(10.0))
                    .bg(style::alpha(0x0d0d0d, 0.9))
                    .text_color(gpui::rgb(0xffffff))
                    .text_size(px(13.0))
                    .line_height(gpui::relative(1.5))
                    .child(help)
                    .when_some(geometry, |help, geometry| help.child(geometry)),
            )
            .css_axis_coordinates()
            .translate_relative(gpui::point(-0.5, 0.0)),
        )
}

/// What the capture question box can do right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AskSend {
    /// Nothing typed yet.
    Empty,
    Ready,
    Sending,
}

/// The question box under a picked capture region: the edge card's composer,
/// floating over the screen. It belongs to the edge, so it is drawn dark
/// whatever the app theme, like the toolbar that opened it.
pub fn capture_ask(
    input: impl IntoElement,
    focus: &gpui::FocusHandle,
    error: Option<gpui::SharedString>,
    send: AskSend,
    on_send: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    use crate::palette as p;
    crate::palette::edge_element(
        div()
            .pixel_snap_border()
            .id("capture-ask")
            .track_focus(focus)
            .w_full()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .p(px(10.0))
            .rounded(px(style::PANEL_RADIUS))
            .bg(style::surface())
            .shadow(style::shadows(true))
            .text_color(style::ink())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().min_h(px(24.0)).px(px(4.0)).pt(px(2.0)).child(input))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(4.0))
                            .text_size(px(11.5))
                            .text_color(p::deleted())
                            .when_some(error, |row, error| row.child(error)),
                    )
                    .child(
                        crate::input_chrome::composer_action(
                            "capture-send",
                            send == AskSend::Ready,
                        )
                        .bg(p::send_bg())
                        .on_click(on_send)
                        .map(|button| match send {
                            AskSend::Sending => {
                                button.child(crate::icons::spinner(14.0, p::blue()))
                            }
                            _ => button.child(crate::icons::icon("arrow-up", 15.0, p::send_mark())),
                        }),
                    ),
            ),
    )
}
