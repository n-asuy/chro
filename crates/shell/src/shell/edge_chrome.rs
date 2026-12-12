//! The four independently painted pieces of the edge toolbar.
use super::*;
use crate::edge::animation::{self, Curve, Timing};
use crate::edge::{
    self, chrome,
    model::{Panel, Side, Status},
    style as e,
};
use gpui::{point, FontWeight};

/// The expanded More menu: one 32px row per item inside 4px of padding.
const MORE_ITEMS: [(&str, &str, T); 3] = [
    ("app", "app", T::EdgeToolbarOpenApp),
    ("settings", "gear", T::EdgeToolbarSettings),
    ("feedback", "feedback", T::EdgeToolbarFeedback),
];
const MORE_ITEMS_HEIGHT: f32 = 8.0 + 32.0 * MORE_ITEMS.len() as f32;

impl ChroShell {
    /// Fill behind a hovered toolbar button, eased in and out like a row.
    fn edge_hover_fill(&self, key: &str, hovered: bool) -> gpui::Rgba {
        let target = if hovered { 1.0 } else { 0.0 };
        e::with_alpha(
            e::hovered(),
            self.edge.animate(|a| {
                a.transition(
                    &format!("finite/{key}/background"),
                    target,
                    target,
                    Timing::new("row-hover", Curve::EdgeOut),
                )
            }),
        )
    }

    /// A circle behind a toolbar glyph that fills while the pointer is on it.
    fn edge_hover_circle(&self, key: &str, left: f32, top: f32) -> gpui::Div {
        let hovered = self.edge.pointer.as_deref() == Some(key);
        div()
            .pixel_snap_border()
            .absolute()
            .left(px(left))
            .top(px(top))
            .size(px(e::TILE_SIZE))
            .rounded_full()
            .bg(self.edge_hover_fill(key, hovered))
    }

    fn edge_folded_chrome(
        &self,
        child: impl IntoElement + Styled,
        name: &str,
        expanded: bool,
        shadows: Vec<gpui::BoxShadow>,
        viewports: Vec<gpui::Bounds<gpui::Pixels>>,
    ) -> AnyElement {
        let (pose, retain_layer, parent_grid) = self.edge.animate(|store| {
            (
                animation::chrome_pose(
                    store,
                    name,
                    expanded,
                    self.edge.hidden,
                    self.edge.prefs.side == Side::Left,
                ),
                animation::chrome_compositor_active(store, name),
                animation::chrome_uses_parent_paint_grid(store, name),
            )
        });
        gpui::transformed(gpui::transformed(child.opacity(pose.opacity)).record_border_box())
            .css_axis_coordinates()
            .composited()
            .when(retain_layer, |view| view.composited_always())
            .when(parent_grid, |view| view.composited_on_parent_grid())
            .raster_shadows(shadows)
            .raster_viewports(viewports)
            .translate_precise(point(pose.offset, 0.0))
            .scale(gpui::size(pose.scale, pose.scale))
            .into_any_element()
    }
    /// CSS promotes the complete items/dots subtree for an active opacity
    /// transition. The containing capsule clips that sampled layer afterward.
    fn edge_more_opacity_group(
        child: impl IntoElement,
        source_height: f32,
        clip_height: f32,
        active: bool,
    ) -> AnyElement {
        let view = gpui::transformed(child)
            .css_axis_coordinates()
            .composited()
            .raster_viewports(vec![gpui::Bounds::new(
                gpui::Point::default(),
                gpui::size(px(34.0), px(source_height)),
            )])
            .when(active, |v| v.composited_always());
        #[cfg(target_os = "macos")]
        let view = view.when(active, |v| {
            v.compositor_rounded_clip(
                gpui::Bounds::new(
                    gpui::Point::default(),
                    gpui::size(px(34.0), px(clip_height)),
                ),
                gpui::Corners::all(px(17.0)),
            )
        });
        #[cfg(not(target_os = "macos"))]
        let _ = clip_height;
        view.into_any_element()
    }
    pub(super) fn edge_toolbar_chrome(
        &mut self,
        x: f32,
        y: f32,
        expanded: bool,
        slots: &[String],
        slot_heights: &[f32],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.edge.animate(|a| {
            animation::begin_chrome_frame(
                a,
                expanded,
                self.edge.hidden,
                self.edge.prefs.side == Side::Left,
            )
        });
        let cap_h = e::capsule_height_with_slots(slot_heights, expanded);
        let cap_top = e::DOCK_WIDTH + e::DOCK_GAP;
        let mut toolbar = div()
            .pixel_snap_border()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(e::DOCK_WIDTH))
            .h(px(cap_top + cap_h + 109.0));
        let morph = self.edge.animate(|a| {
            a.transition(
                "finite/chrome/capsule/morph",
                if expanded { 1.0 } else { 0.0 },
                if expanded { 1.0 } else { 0.0 },
                if expanded {
                    Timing::new("chrome-morph", Curve::EdgeOut).delay("capsule-delay")
                } else {
                    Timing::new("chrome-morph", Curve::EdgeOut)
                },
            )
        });
        let cap_width = e::css_px(
            e::TAB_WIDTH + (e::DOCK_WIDTH - e::TAB_WIDTH) * morph,
            self.edge.display_scale,
        );
        let radius = 6.0 + (999.0 - 6.0) * morph;
        let capsule_shadows = e::capsule_shadows(morph);
        let mut capsule_viewports = Vec::new();
        let mut capsule = div()
            .pixel_snap_border()
            .id("edge-capsule")
            .state_transition(gpui::StateTransition::none())
            .absolute()
            .top(px(cap_top))
            .left(px(e::css_px(
                (if self.edge.prefs.side == Side::Left {
                    -8.5
                } else {
                    30.0
                }) * (1.0 - morph),
                self.edge.display_scale,
            )))
            .w(px(cap_width))
            .h(px(cap_h))
            .bg(e::surface())
            .rounded_tl(px(if self.edge.prefs.side == Side::Left {
                999.0 * morph
            } else {
                radius
            }))
            .rounded_bl(px(if self.edge.prefs.side == Side::Left {
                999.0 * morph
            } else {
                radius
            }))
            .rounded_tr(px(if self.edge.prefs.side == Side::Left {
                radius
            } else {
                999.0 * morph
            }))
            .rounded_br(px(if self.edge.prefs.side == Side::Left {
                radius
            } else {
                999.0 * morph
            }))
            .shadow(capsule_shadows.clone());
        if !expanded {
            capsule = capsule
                .cursor_pointer()
                .on_click(cx.listener(|shell, _, _, cx| {
                    shell.edge_open_unread(cx);
                    cx.notify();
                }));
        }
        capsule = capsule.child(self.edge_measure("capsule".into()));
        // Original edge-toolbar.tsx paints both absolute flares before any
        // dot slot. Keep this DOM paint order across promoted ring sources.
        let flare_opacity = self.edge.animate(|a| {
            a.transition(
                "finite/flare",
                if expanded { 0.0 } else { 1.0 },
                if expanded { 0.0 } else { 1.0 },
                Timing::new("flare-fade", Curve::Ease),
            )
        });
        let flare_active = self.edge.animate(|a| a.transition_active("finite/flare"));
        for top in [true, false] {
            if e::flare_in_capsule_record(flare_opacity, flare_active) {
                capsule_viewports.push(gpui::Bounds::new(
                    point(
                        px(if self.edge.prefs.side == Side::Left {
                            0.0
                        } else {
                            cap_width - 6.0
                        }),
                        px(if top { -6.0 } else { cap_h }),
                    ),
                    gpui::size(px(6.0), px(6.0)),
                ));
            }
            let flare = gpui::svg()
                .pixel_snap()
                .raster_at_device_scale()
                .overflow_visible()
                .path(if top {
                    "icons/edge/flare-top.svg"
                } else {
                    "icons/edge/flare-bottom.svg"
                })
                .absolute()
                .when(self.edge.prefs.side == Side::Left, |svg| svg.left(px(0.0)))
                .when(self.edge.prefs.side != Side::Left, |svg| svg.right(px(0.0)))
                .top(px(if top { -6.0 } else { cap_h }))
                .size(px(6.0))
                .text_color(e::surface())
                .opacity(flare_opacity);
            capsule = capsule.child(
                gpui::transformed(flare)
                    .css_axis_coordinates()
                    .composited()
                    .raster_viewports(vec![chrome::flare_raster_viewport()])
                    .when(flare_active, |view| view.composited_always())
                    .scale(gpui::size(
                        if self.edge.prefs.side == Side::Left {
                            -1.0
                        } else {
                            1.0
                        },
                        1.0,
                    )),
            );
        }
        let dots = self.edge_dots(cx);
        for (index, id) in slots.iter().enumerate() {
            let Some(task) = self.edge_backend_task(id, cx).cloned() else {
                continue;
            };
            let status = dots
                .iter()
                .find(|dot| dot.id == *id)
                .map(|dot| dot.status)
                .unwrap_or(Status::Idle);
            let tile_ring = self.edge.ring_timeline(id, status, false);
            let tab_ring = self.edge.ring_timeline(id, status, true);
            let slot_top = if expanded {
                5.0 + slot_heights[..index].iter().sum::<f32>()
            } else {
                9.5 + slot_heights[..index].iter().sum::<f32>()
            };
            let slot_h = slot_heights[index];
            let slot_opacity = self.edge.animate(|a| self.edge.slot_growth.opacity(id, a));
            let slot_w = if expanded { e::DOCK_WIDTH } else { 15.0 };
            // The button contributes its complete hit/paint viewport to the
            // capsule record, including the collapsed slot's overflow.
            capsule_viewports.push(gpui::Bounds::new(
                point(
                    px(e::css_center(cap_width, slot_w, self.edge.display_scale)),
                    px(slot_top),
                ),
                gpui::size(px(slot_w), px(slot_h)),
            ));
            let mut slot = div()
                .pixel_snap_border()
                .id(SharedString::from(format!("edge-tile-{id}")))
                .state_transition(gpui::StateTransition::none())
                .absolute()
                .left(px(e::css_center(
                    cap_width,
                    slot_w,
                    self.edge.display_scale,
                )))
                .top(px(slot_top))
                .w(px(slot_w))
                .h(px(slot_h))
                .opacity(slot_opacity)
                .child(self.edge_geometry(format!("tile:{id}"), expanded));
            {
                let focused = self.edge.pointer.as_deref() == Some(&format!("tile:{id}"))
                    || matches!(&self.edge.panel,Panel::Session(open) if open==id);
                let icon_name = self.api.task_icon(task.id).or_else(|| task.icon.clone());
                let tile_opacity = self.edge.animate(|a| {
                    a.transition(
                        &format!("finite/tile/{id}/opacity"),
                        if expanded { 1.0 } else { 0.0 },
                        if expanded { 1.0 } else { 0.0 },
                        Timing::new("chrome-fade", Curve::EdgeOut),
                    )
                });
                let tile_scale = self.edge.animate(|a| {
                    a.transition_precise(
                        &format!("finite/tile/{id}/scale"),
                        if expanded { 1.0 } else { 0.6 },
                        if expanded { 1.0 } else { 0.6 },
                        Timing::new("chrome-fade", Curve::EdgeOut),
                    )
                });
                let tile = div()
                    .pixel_snap_border()
                    .absolute()
                    .left(px(e::css_percent_center(
                        slot_w,
                        e::TILE_SIZE,
                        self.edge.display_scale,
                    )))
                    .top(px(e::css_percent_center(
                        slot_h,
                        e::TILE_SIZE,
                        self.edge.display_scale,
                    )))
                    .opacity(tile_opacity)
                    .size(px(e::TILE_SIZE))
                    .rounded(px(e::TILE_RADIUS))
                    .bg(self.edge_hover_fill(&format!("tile/{id}"), focused))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(edge::glyphs::render(
                        icon_name.as_deref(),
                        e::TILE_ICON,
                        if focused { e::ink() } else { e::tool_ink() },
                    ))
                    .child(chrome::retained_ring(status, false, tile_ring))
                    .child(self.edge_geometry(format!("tile-visual:{id}"), false));
                let open = id.clone();
                slot = slot
                    .child(
                        gpui::transformed(tile)
                            .css_axis_coordinates()
                            .composited()
                            .when(chrome::tile_ring_record_promoted(status), |view| {
                                view.composited_always()
                            })
                            .when(
                                self.edge.animate(|a| {
                                    animation::compositor_transition_active(
                                        a,
                                        &format!("tile/{id}"),
                                    )
                                }),
                                |view| view.composited_always(),
                            )
                            .raster_viewports(vec![chrome::tile_raster_viewport(status)])
                            .pixel_snap_origin()
                            .scale(gpui::size(tile_scale, tile_scale)),
                    )
                    .cursor_default()
                    .when(expanded, |d| {
                        d.on_click(cx.listener(move |shell, _, _, cx| {
                            if shell.edge.panel == Panel::Session(open.clone()) {
                                shell.close_edge_panel(cx);
                            } else {
                                shell.edge_open_session(open.clone(), cx);
                            }
                        }))
                    });
            }
            let tab_opacity = self.edge.animate(|a| {
                a.transition(
                    &format!("finite/tab/{id}/opacity"),
                    if expanded { 0.0 } else { 1.0 },
                    if expanded { 0.0 } else { 1.0 },
                    Timing::new("chrome-fade", Curve::EdgeOut),
                )
            });
            let tab_scale = self.edge.animate(|a| {
                a.transition_precise(
                    &format!("finite/tab/{id}/scale"),
                    if expanded { 0.5 } else { 1.0 },
                    if expanded { 0.5 } else { 1.0 },
                    Timing::new("chrome-fade", Curve::EdgeOut),
                )
            });
            slot = slot.child(
                gpui::transformed(
                    div()
                        .pixel_snap_border()
                        .absolute()
                        .left(px(e::css_grid_center(slot_w, 7.0, self.edge.display_scale)))
                        .top(px(e::css_grid_center(slot_h, 7.0, self.edge.display_scale)))
                        .size(px(7.0))
                        .opacity(tab_opacity)
                        .child(chrome::retained_ring(status, true, tab_ring))
                        .child(self.edge_geometry(format!("tab-visual:{id}"), false)),
                )
                .css_axis_coordinates()
                .composited()
                .when(
                    self.edge.animate(|a| {
                        animation::compositor_transition_active(a, &format!("tab/{id}"))
                    }),
                    |view| view.composited_always(),
                )
                .raster_viewports(vec![chrome::ring_raster_viewport(true)])
                .pixel_snap_origin()
                .scale(gpui::size(
                    if self.edge.prefs.side == Side::Left {
                        -tab_scale
                    } else {
                        tab_scale
                    },
                    tab_scale,
                )),
            );
            // The original ::after exists even at opacity zero. Its border box
            // participates in CSS paint-chunk overlap and source allocation.
            {
                let flashing = self.edge.flashes.get(id);
                let halo = if expanded { 34.0 } else { 13.0 };
                let (opacity, scale) = if let Some(at) = flashing {
                    let version = at.to_string();
                    self.edge.animate(|store| {
                        let opacity = store.keyframe(
                            &format!("finite/halo/{id}/opacity"),
                            &version,
                            "flash-halo",
                            Curve::EdgeOut,
                            animation::HALO_OPACITY,
                        ) as f32;
                        let scale = store.keyframe_with_base(
                            &format!("finite/halo/{id}/scale"),
                            &version,
                            "flash-halo",
                            Curve::EdgeOut,
                            animation::SLOT_HALO_SCALE,
                            1.0,
                        );
                        (opacity, scale)
                    })
                } else {
                    (0.0, 1.0)
                };
                slot = slot.child(
                    gpui::transformed(
                        div()
                            .pixel_snap_border()
                            .absolute()
                            .left(px((slot_w - halo) / 2.0))
                            .top(px((slot_h - halo) / 2.0))
                            .size(px(halo))
                            .border_1()
                            .border_color(e::with_alpha(e::done(), 0.45))
                            .rounded_full()
                            .opacity(opacity),
                    )
                    .css_axis_coordinates()
                    .when(flashing.is_none(), |view| view.record_paint_border_box())
                    .when(flashing.is_some(), |view| view.composited())
                    .scale(gpui::size(scale, scale)),
                );
            }
            capsule = capsule.child(gpui::transformed(slot).record_border_box());
        }
        {
            let all_top = if !expanded {
                9.5 + slot_heights.iter().sum::<f32>()
            } else if slots.is_empty() {
                6.0
            } else {
                13.0 + slot_heights.iter().sum::<f32>()
            };
            if expanded && !slots.is_empty() {
                capsule = capsule.child(
                    div()
                        .pixel_snap_border()
                        .absolute()
                        .left(px(e::css_center(cap_width, 14.0, self.edge.display_scale)))
                        .top(px(all_top - 5.0))
                        .w(px(14.0))
                        .h(px(1.0))
                        .bg(e::hairline())
                        .child(self.edge_measure("all-rule".into())),
                );
            }
            let hidden = dots.len().saturating_sub(slots.len());
            let off_status = if dots
                .iter()
                .any(|d| !slots.contains(&d.id) && d.status == Status::Waiting)
            {
                Status::Waiting
            } else if dots
                .iter()
                .any(|d| !slots.contains(&d.id) && d.status == Status::Done)
            {
                Status::Done
            } else {
                Status::Idle
            };
            let mut all = div()
                .pixel_snap_border()
                .id("edge-all")
                .state_transition(gpui::StateTransition::none())
                .absolute()
                .top(px(all_top))
                .left(px(e::css_center(cap_width, 34.0, self.edge.display_scale)))
                .w(px(34.0))
                .h(px(if expanded { 32.0 } else { 0.0 }))
                .cursor_default()
                .when(expanded, |d| {
                    d.on_click(cx.listener(|shell, _, _, cx| {
                        if matches!(shell.edge.panel, Panel::List { held: true }) {
                            shell.close_edge_panel(cx);
                        } else {
                            shell.edge.open_panel(Panel::List { held: true });
                        }
                        cx.notify();
                    }))
                })
                .child(self.edge_geometry("all".into(), expanded && !self.edge.hidden));
            let tile_opacity = self.edge.animate(|a| {
                a.transition(
                    "finite/tile/all/opacity",
                    if expanded { 1.0 } else { 0.0 },
                    if expanded { 1.0 } else { 0.0 },
                    Timing::new("chrome-fade", Curve::EdgeOut),
                )
            });
            let tile_scale = self.edge.animate(|a| {
                a.transition_precise(
                    "finite/tile/all/scale",
                    if expanded { 1.0 } else { 0.6 },
                    if expanded { 1.0 } else { 0.6 },
                    Timing::new("chrome-fade", Curve::EdgeOut),
                )
            });
            let mut tile = div()
                .pixel_snap_border()
                .absolute()
                .left(px(3.0))
                .top(px(if expanded { 2.0 } else { -14.0 }))
                .opacity(tile_opacity)
                .size(px(e::TILE_SIZE))
                .rounded(px(e::TILE_RADIUS))
                .bg({
                    // At rest the tile keeps its faint fill; hovered or
                    // open, it takes the hover fill.
                    let hovered = self.edge.pointer.as_deref() == Some("all")
                        || matches!(self.edge.panel, Panel::List { .. });
                    let progress = self.edge.animate(|a| {
                        let target = if hovered { 1.0 } else { 0.0 };
                        a.transition(
                            "finite/tile/all/background",
                            target,
                            target,
                            Timing::new("row-hover", Curve::EdgeOut),
                        )
                    });
                    e::mix(e::with_alpha(e::raised(), 0.5), e::hovered(), progress)
                })
                .child(
                    chrome::glyph("all", 18.0)
                        .text_color(e::tool_ink())
                        .absolute()
                        .left(px(5.0))
                        .top(px(if hidden > 0 { -0.75 } else { 5.0 }))
                        .opacity(0.72),
                )
                .child(chrome::retained_ring(
                    off_status,
                    false,
                    self.edge.ring_timeline("all", off_status, false),
                ));
            if hidden > 0 {
                tile = tile.child(
                    div()
                        .pixel_snap_border()
                        .absolute()
                        .top(px(14.75))
                        .w_full()
                        .h(px(9.0))
                        .text_size(px(9.0))
                        .line_height(px(9.0))
                        .css_letter_spacing(px(-0.55))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_center()
                        .text_color(e::secondary_ink())
                        .child(format!("+{hidden}")),
                );
            }
            all = all.child(
                gpui::transformed(tile)
                    .css_axis_coordinates()
                    .composited()
                    .when(
                        self.edge
                            .animate(|a| animation::compositor_transition_active(a, "tile/all")),
                        |view| view.composited_always(),
                    )
                    .raster_viewports(vec![chrome::tile_raster_viewport(off_status)])
                    .pixel_snap_origin()
                    .scale(gpui::size(tile_scale, tile_scale)),
            );
            capsule = capsule.child(all);
        }
        let mut take_x = 1.0;
        let mut take_y = 1.0;
        if !expanded && self.edge.take_generation > 0 {
            let version = self.edge.take_generation.to_string();
            (take_x, take_y) = self.edge.animate(|store| {
                (
                    store.keyframe(
                        "finite/take/x",
                        &version,
                        "take",
                        Curve::Spring,
                        animation::TAKE_X,
                    ),
                    store.keyframe(
                        "finite/take/y",
                        &version,
                        "take",
                        Curve::Spring,
                        animation::TAKE_Y,
                    ),
                )
            });
        }
        let capsule = self.edge_folded_chrome(
            capsule,
            "capsule",
            expanded,
            capsule_shadows,
            capsule_viewports.clone(),
        );
        // The source paints Inbox before capsule. Keep the complete Inbox
        // shadow stack before independently composited tile descendants.
        let capsule = gpui::transformed(capsule)
            .css_axis_coordinates()
            .composite_scaled_descendants()
            .raster_viewports(capsule_viewports)
            .scale(gpui::size(take_x, take_y))
            .origin(point(
                if self.edge.prefs.side == Side::Left {
                    0.0
                } else {
                    1.0
                },
                0.5,
            ));
        {
            let inbox = div()
                .pixel_snap_border()
                .id("edge-inbox")
                .state_transition(gpui::StateTransition::none())
                .absolute()
                .size(px(34.0))
                .rounded_full()
                .bg(e::surface())
                .shadow(e::shadows(false))
                .flex()
                .items_center()
                .justify_center()
                .cursor_default()
                .on_click(cx.listener(|shell, _, _, cx| {
                    if shell.edge.panel == Panel::Unread {
                        shell.close_edge_panel(cx);
                    } else {
                        shell.edge_open_unread(cx);
                    }
                    cx.notify();
                }))
                .child(self.edge_hover_circle("inbox", 3.0, 3.0))
                .child(self.edge_geometry("inbox".into(), expanded && !self.edge.hidden))
                .child(chrome::glyph("inbox", 20.0));
            toolbar = toolbar
                .child(self.edge_folded_chrome(
                    inbox,
                    "inbox",
                    expanded,
                    e::shadows(false),
                    Vec::new(),
                ))
                .child(capsule);
            let tools_top = cap_top + cap_h + e::DOCK_GAP;
            let mut tools = div()
                .pixel_snap_border()
                .id("edge-tools")
                .state_transition(gpui::StateTransition::none())
                .absolute()
                .top(px(tools_top))
                .w(px(34.0))
                .h(px(60.0))
                .rounded_full()
                .bg(e::surface())
                .shadow(e::shadows(false))
                .child(self.edge_geometry("tools".into(), expanded && !self.edge.hidden));
            let mic = div()
                .pixel_snap_border()
                .id("edge-voice")
                .absolute()
                .top(px(3.0))
                .w(px(34.0))
                .h(px(27.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_default()
                .on_click(cx.listener(|shell, _, _, cx| shell.edge_begin_talk(None, cx)))
                .child(self.edge_hover_circle("mic", 3.0, -0.5))
                .child(self.edge_geometry("mic".into(), expanded && !self.edge.hidden));
            let mic = if self.edge.talk.active() {
                mic.child(
                    div()
                        .pixel_snap_border()
                        .flex()
                        .items_center()
                        .gap(px(2.5))
                        .h(px(14.0))
                        .children(
                            crate::edge::model::bar_heights(&self.edge.levels)
                                .into_iter()
                                .enumerate()
                                .map(|(index, h)| {
                                    let h = self.edge.animate(|a| {
                                        a.transition(
                                            &format!("finite/levels/tool/{index}"),
                                            h as f64,
                                            3.0,
                                            Timing::new("bar-step", Curve::Linear),
                                        )
                                    });
                                    div()
                                        .pixel_snap_border()
                                        .w(px(3.0))
                                        .h(px(e::css_px(h, self.edge.display_scale)))
                                        .rounded(px(2.0))
                                        .bg(e::tool_ink())
                                }),
                        ),
                )
            } else {
                mic.child(chrome::glyph("mic", 19.0))
            };
            tools = tools.child(mic).child(
                div()
                    .pixel_snap_border()
                    .id("edge-capture")
                    .absolute()
                    .top(px(30.0))
                    .w(px(34.0))
                    .h(px(27.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_default()
                    .on_click(
                        cx.listener(|shell, _, window, cx| shell.edge_capture(None, window, cx)),
                    )
                    .child(self.edge_hover_circle("camera", 3.0, -0.5))
                    .child(self.edge_geometry("camera".into(), expanded && !self.edge.hidden))
                    .child(chrome::glyph("camera", 19.0)),
            );
            let more_height = e::css_px(
                self.edge.animate(|a| {
                    a.transition(
                        "finite/more/height",
                        if self.edge.more_open {
                            f64::from(MORE_ITEMS_HEIGHT)
                        } else {
                            34.0
                        },
                        34.0,
                        if expanded {
                            Timing::new("chrome-height", Curve::EdgeOut).delay("more-delay")
                        } else {
                            Timing::new("chrome-height", Curve::EdgeOut)
                        },
                    )
                }),
                self.edge.display_scale,
            );
            let mut more = div()
                .pixel_snap_border()
                .id("edge-more")
                .state_transition(gpui::StateTransition::none())
                .absolute()
                .top(px(tools_top + 60.0 + e::DOCK_GAP))
                .w(px(34.0))
                .h(px(more_height))
                .rounded_full()
                .bg(e::surface())
                .shadow(e::shadows(false))
                .overflow_hidden()
                .child(self.edge_geometry("more".into(), expanded && !self.edge.hidden));
            let items_opacity = self.edge.animate(|a| {
                a.transition(
                    "finite/more/items",
                    if self.edge.more_open { 1.0 } else { 0.0 },
                    if self.edge.more_open { 1.0 } else { 0.0 },
                    Timing::new("more-items-fade", Curve::Ease).delay("more-items-delay"),
                )
            });
            let mut more_items = div()
                .pixel_snap_border()
                .absolute()
                .top_0()
                .left_0()
                .w(px(34.0))
                .h(px(MORE_ITEMS_HEIGHT))
                .opacity(items_opacity);
            {
                for (index, (action, glyph, _title)) in MORE_ITEMS.into_iter().enumerate() {
                    more_items = more_items.child(
                        div()
                            .pixel_snap_border()
                            .id(("edge-more-item", index))
                            .state_transition(gpui::StateTransition::none())
                            .absolute()
                            .top(px(4.0 + 32.0 * index as f32))
                            .w(px(34.0))
                            .h(px(32.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .state_transition(gpui::StateTransition::none())
                                    .opacity(0.92)
                                    .when(self.edge.more_open, |glyph| {
                                        glyph.hover(|style| style.opacity(1.0))
                                    })
                                    .child(chrome::glyph(glyph, 18.0)),
                            )
                            .when(self.edge.more_open, |row| {
                                row.on_click(cx.listener(move |shell, _, _, cx| {
                                    match action {
                                        "app" | "feedback" => shell.show_in_main_window(
                                            ShellRoute::View(action.into()),
                                            cx,
                                        ),
                                        _ => {
                                            if shell.edge.panel == Panel::Settings {
                                                shell.close_edge_panel(cx);
                                            } else {
                                                shell.edge.open_panel(Panel::Settings);
                                            }
                                        }
                                    }
                                    cx.notify();
                                }))
                            }),
                    );
                }
            }
            let items_active = self
                .edge
                .animate(|a| a.transition_active("finite/more/items"));
            let items_group = Self::edge_more_opacity_group(
                more_items,
                MORE_ITEMS_HEIGHT,
                more_height,
                items_active,
            );
            let dots_opacity = self.edge.animate(|a| {
                a.transition(
                    "finite/more/dots",
                    if self.edge.more_open { 0.0 } else { 1.0 },
                    if self.edge.more_open { 0.0 } else { 1.0 },
                    Timing::new("more-dots-fade", Curve::Ease),
                )
            });
            if !self.edge.more_open {
                more = more
                    .cursor_default()
                    .on_click(cx.listener(|shell, _, _, cx| {
                        shell.edge.more_open = true;
                        cx.notify();
                    }));
            }
            let more_dots = div()
                .pixel_snap_border()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .opacity(dots_opacity)
                .child(chrome::glyph("more", 18.0));
            let dots_active = self
                .edge
                .animate(|a| a.transition_active("finite/more/dots"));
            // Original DOM and compositor order: dots, then items. The layers
            // overlap during opening; reversing them changes their alpha blend.
            more = more.children(chrome::more_children(
                Self::edge_more_opacity_group(more_dots, more_height, more_height, dots_active),
                items_group,
            ));
            toolbar = toolbar
                .child(self.edge_folded_chrome(
                    tools,
                    "tools",
                    expanded,
                    e::shadows(false),
                    Vec::new(),
                ))
                .child(self.edge_folded_chrome(
                    more,
                    "more",
                    expanded,
                    e::shadows(false),
                    Vec::new(),
                ));
        }
        let hint_on =
            !expanded && (self.edge.hint || self.edge.pointer.as_deref() == Some("toolbar"));
        let hint_opacity = self.edge.animate(|a| {
            a.transition(
                "finite/hint",
                if hint_on { 1.0 } else { 0.0 },
                0.0,
                Timing::new("hint-fade", Curve::Ease),
            )
        });
        let hint_transition_active = self.edge.animate(|a| a.transition_active("finite/hint"));
        toolbar = toolbar.child(
            gpui::transformed(
                div()
                    .pixel_snap_border()
                    .absolute()
                    .right(px(13.0))
                    .top(px(42.0 + cap_h.round() / 2.0))
                    .h(px(26.0))
                    .px(px(11.0))
                    .rounded(px(13.0))
                    .bg(e::surface())
                    .shadow(e::shadows(false))
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .opacity(hint_opacity)
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .child(self.edge_geometry("hint".into(), false))
                    .child(self.text(T::EdgeToolbarHint)),
            )
            // The pure CSS translate retains containing-grid paint offsets inside
            // its own source. Keep fractional text offsets while borders snap,
            // then apply the percentage translation outside flex layout.
            .css_axis_coordinates()
            .composited_on_parent_grid()
            .raster_border_box()
            .when(hint_transition_active, |view| view.composited_always())
            .raster_shadows(e::shadows(false))
            .translate_relative(point(0.0, -0.5)),
        );
        // The original expanded toolbar is itself a data-edge-hit surface.
        // Its hidden-presence rule has no transition on this parent; the
        // individual chrome timelines still animate underneath it.
        gpui::transformed(toolbar.opacity(if expanded && self.edge.hidden {
            0.0
        } else {
            1.0
        }))
        .css_axis_coordinates()
        .composited()
        .translate(point(
            px(if expanded && self.edge.hidden {
                if self.edge.prefs.side == Side::Left {
                    -40.0
                } else {
                    40.0
                }
            } else {
                0.0
            }),
            px(0.0),
        ))
        .into_any_element()
    }
}
