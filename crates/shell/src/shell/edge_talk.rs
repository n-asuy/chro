//! The always-mounted speech pill: its CSS transitions survive close/reopen.
use super::*;
use crate::edge::{
    animation::{self, Curve, Timing},
    model::{self, Talk},
    style as e,
};
use gpui::{point, FontWeight};

impl ChroShell {
    pub(super) fn edge_talk_chrome(&mut self, width: f32, y: f32, left: bool) -> AnyElement {
        let on = self.edge.talk != Talk::Idle;
        let note = matches!(self.edge.talk, Talk::Notice(_));
        let (talk_width, opacity) = self.edge.animate(|a| {
            let grow = if on {
                Timing::new("talk-open-grow", Curve::Spring).delay("talk-open-delay")
            } else {
                Timing::new("talk-close-shrink", Curve::EdgeOut)
            };
            let fade = Timing::new(
                if on {
                    "talk-open-fade"
                } else {
                    "talk-close-fade"
                },
                Curve::EdgeOut,
            );
            (
                a.transition(
                    "finite/talk/width",
                    if note {
                        408.0
                    } else if on {
                        312.0
                    } else {
                        48.0
                    },
                    48.0,
                    grow,
                ),
                a.transition("finite/talk/opacity", if on { 1.0 } else { 0.0 }, 0.0, fade),
            )
        });
        let talk_width = e::css_px(talk_width, self.edge.display_scale);
        let text = match &self.edge.talk {
            Talk::Listening { text, .. } => text.as_str(),
            _ => "",
        };
        self.edge.transcript = model::next_chunks(&self.edge.transcript, text);
        let mut pill = div()
            .pixel_snap_border()
            .id("edge-talk")
            .state_transition(gpui::StateTransition::none())
            .absolute()
            .left(px(if left {
                65.5
            } else {
                width - 65.5 - talk_width
            }))
            .top(px(y))
            .w(px(talk_width))
            .h(px(48.0))
            .px(px(18.0))
            .rounded(px(15.0))
            .bg(e::surface())
            .shadow(e::shadows(false))
            .text_size(px(if note { 13.0 } else { 14.0 }))
            .css_letter_spacing(px(-0.2))
            .text_color(e::ink())
            .flex()
            .items_center()
            .gap(px(10.0))
            .overflow_hidden()
            .opacity(opacity)
            .child(self.edge_geometry("talk".into(), false));
        match &self.edge.talk {
            Talk::Starting(_) | Talk::Listening { .. } => {
                let mut line = div()
                    .pixel_snap_border()
                    .flex_none()
                    .flex()
                    .whitespace_nowrap();
                for chunk in &self.edge.transcript {
                    let progress = self.edge.animate(|a| {
                        a.keyframe_both(
                            &format!("finite/word/{}", chunk.key),
                            "mounted",
                            "word-in",
                            Curve::EdgeOut,
                            animation::FADE_IN,
                        )
                    }) as f32;
                    line = line.child(
                        gpui::transformed(
                            div()
                                .pixel_snap_border()
                                .flex_none()
                                .opacity(progress)
                                .text_color(e::mix(e::quiet_ink(), e::ink(), progress))
                                .child(chunk.text.clone()),
                        )
                        .css_axis_coordinates()
                        .composited_always()
                        .raster_inline_text(),
                    );
                }
                let scroll = self.edge.talk_scroll.clone();
                pill = pill.child(
                    div()
                        .pixel_snap_border()
                        .id("edge-talk-text")
                        .flex_1()
                        .min_w_0()
                        .overflow_x_scroll()
                        .track_scroll(&scroll)
                        .child(line)
                        .child(
                            gpui::canvas(
                                move |_, window, _| {
                                    let next = point(-scroll.max_offset().x, px(0.0));
                                    if scroll.offset() != next {
                                        scroll.set_offset(next);
                                        window.request_animation_frame();
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        ),
                );
            }
            Talk::Sent { title, .. } => {
                let fade = self.edge.animate(|a| {
                    a.keyframe(
                        "finite/receipt",
                        "sent",
                        "receipt-in",
                        Curve::EdgeOut,
                        animation::FADE_IN,
                    )
                }) as f32;
                let receipt_active = self
                    .edge
                    .animate(|a| a.mounted_age("finite/receipt"))
                    .is_some_and(|age| age >= 0.0 && age < animation::ms("receipt-in"));
                let phase = self
                    .edge
                    .animate(|a| a.cycle("ring/live", "mounted", "live-pulse"));
                pill = pill
                    .child(
                        gpui::transformed(
                            div()
                                .pixel_snap_border()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .text_color(e::secondary_ink())
                                .opacity(fade)
                                .child(
                                    crate::edge::chrome::glyph_with_stroke(
                                        "check",
                                        15.0,
                                        e::RECEIPT_CHECK_STROKE,
                                    )
                                    .text_color(e::secondary_ink()),
                                )
                                .child(
                                    div()
                                        .pixel_snap_border()
                                        .flex()
                                        .min_w_0()
                                        .whitespace_nowrap()
                                        .child(
                                            div()
                                                .pixel_snap_border()
                                                .flex_none()
                                                .child(
                                                    self.edge_geometry(
                                                        "receipt-prefix".into(),
                                                        false,
                                                    ),
                                                )
                                                // React emits the translation and NBSP as two
                                                // inline fragments, each rounded on the text grid.
                                                .flex()
                                                .child(self.text(T::EdgeToolbarSentTo))
                                                .child("\u{a0}"),
                                        )
                                        .child(
                                            div()
                                                .pixel_snap_border()
                                                .min_w_0()
                                                .truncate()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(e::ink())
                                                .child(
                                                    self.edge_geometry(
                                                        "receipt-title".into(),
                                                        false,
                                                    ),
                                                )
                                                .child(title.clone()),
                                        )
                                        .child(
                                            div()
                                                .pixel_snap_border()
                                                .flex_none()
                                                .child(
                                                    self.edge_geometry(
                                                        "receipt-suffix".into(),
                                                        false,
                                                    ),
                                                )
                                                .flex()
                                                .child("\u{a0}· ")
                                                .child(self.text(T::EdgeToolbarThisMac)),
                                        ),
                                ),
                        )
                        .css_axis_coordinates()
                        .when(receipt_active, |view| {
                            view.composited_always().raster_border_box()
                        }),
                    )
                    .child(
                        gpui::transformed(
                            div()
                                .pixel_snap_border()
                                .size(px(9.0))
                                .flex_none()
                                .rounded_full()
                                .bg(e::running())
                                .opacity(animation::breathe(phase, 0.45)),
                        )
                        .css_axis_coordinates()
                        .composited_always()
                        .raster_border_box(),
                    );
            }
            Talk::Notice(text) => {
                pill = pill.pl(px(16.0)).pr(px(8.0)).child(
                    div()
                        .pixel_snap_border()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(e::secondary_ink())
                        .child(text.clone()),
                );
            }
            Talk::Idle => {}
        }
        gpui::transformed(pill)
            .css_axis_coordinates()
            .composited_always()
            .raster_border_box()
            .raster_shadows(e::shadows(false))
            .into_any_element()
    }
}
