//! References as a bottom sheet: the line of descent through the session
//! (what it came from, what continued it, what it delegated), then the
//! sessions it uses and those that refer to it.
use super::sessions::state_mark;
use crate::lineage::{lineage, sessions_count, Node};
use crate::m3::{self, Scheme, SchemeExt};
use crate::phone::Phone;
use gpui::{div, prelude::*, px, relative, AnyElement, Context, IntoElement};
use ios::screens::sessions::layout::RunState;
use ios::services::conversation::Relation;
use ios::theme::{Palette, ThemeExt};
use ios::ui::glyphs::relation_color;

/// Centre of the line's dots.
const SPINE_X: f32 = 36.;

impl Phone {
    pub(crate) fn references_sheet(&mut self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let s = cx.scheme().clone();
        let p = cx.palette().clone();
        let Some(line) = lineage(&self.store, id, self.nav.lineage_unfolded, Phone::now()) else {
            return div().into_any_element();
        };
        let header = div()
            .flex_none()
            .px(px(24.))
            .pb(px(12.))
            .line_height(relative(1.3))
            .child(m3::text(div(), 22., 400.).child("References"))
            .child(
                m3::text(div(), 14., 400.)
                    .text_color(s.on_surface_variant)
                    .child(sessions_count(line.total)),
            );
        let nodes: Vec<&Node> = line
            .upstream
            .iter()
            .chain([&line.current])
            .chain(&line.downstream)
            .collect();
        let count = nodes.len();
        let mut body = div()
            .id("references-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb(px(12. + self.insets.bottom));
        for (n, node) in nodes.into_iter().enumerate() {
            body = body.child(self.lineage_row(node, n > 0, n + 1 < count, &s, &p, cx));
        }
        if line.folded > 0 {
            body = body.child(
                m3::text(div(), 13., 400.)
                    .id("references-unfold")
                    .pl(px(60.))
                    .pr(px(24.))
                    .pt(px(2.))
                    .pb(px(8.))
                    .text_color(s.on_surface_variant)
                    .child(format!("{} more delegated", line.folded))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.nav.lineage_unfolded = true;
                        cx.notify();
                    })),
            );
        }
        let mut others = div().mt(px(6.)).flex().flex_col();
        for node in &line.uses {
            others = others.child(self.reference_row(&node.id, &node.title, Relation::Uses, cx));
        }
        match line.referenced_by.as_slice() {
            [] => {}
            [only] => {
                others = others.child(self.reference_row(
                    &only.id,
                    &only.title,
                    Relation::ReferencedBy,
                    cx,
                ))
            }
            referrers => {
                let open = self.nav.referrers_open;
                others = others.child(
                    reference_line(
                        "references-referrers",
                        sessions_count(referrers.len()),
                        Relation::ReferencedBy,
                        Some(if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        }),
                        &s,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.nav.referrers_open = !this.nav.referrers_open;
                        cx.notify();
                    })),
                );
                if open {
                    for node in referrers {
                        others = others.child(self.reference_row(
                            &node.id,
                            &node.title,
                            Relation::ReferencedBy,
                            cx,
                        ));
                    }
                }
            }
        }
        let content = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(body.child(others))
            .into_any_element();
        let phone = cx.entity().downgrade();
        m3::bottom_sheet(
            self.insets.top + 110.,
            move |_, cx| {
                phone.update(cx, |this, cx| this.dismiss_sheet(cx)).ok();
            },
            content,
            &s,
        )
    }

    /// One session on the line: its dot on the spine, the relation, the
    /// title and what the session is.
    fn lineage_row(
        &self,
        node: &Node,
        joins_above: bool,
        joins_below: bool,
        s: &Scheme,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = node.relation.is_none();
        let ring = node
            .relation
            .map_or(s.on_surface, |relation| relation_color(relation, p));
        let spine = |top: bool| {
            div()
                .absolute()
                .left(px(SPINE_X - 1.))
                .w(px(2.))
                .bg(s.outline_variant)
                .map(|l| {
                    if top {
                        l.top_0().bottom(relative(0.5))
                    } else {
                        l.top(relative(0.5)).bottom_0()
                    }
                })
        };
        let dot = div()
            .absolute()
            .left(px(SPINE_X - 6.))
            .top(relative(0.5))
            .mt(px(-6.))
            .size(px(12.))
            .rounded_full()
            .map(|d| {
                if current {
                    d.bg(s.on_surface)
                } else {
                    d.bg(s.surface_container_low).border_2().border_color(ring)
                }
            });
        let finished_mark = node
            .relation
            .filter(|r| matches!(r, Relation::DelegatedTo | Relation::DelegatedFrom))
            .map(|_| state_mark(&node.id, node.state, s))
            .filter(|_| node.state != RunState::Pending);
        let id = node.id.clone();
        div()
            .id(gpui::ElementId::Name(format!("lineage-{}", node.id).into()))
            .relative()
            .flex()
            .items_center()
            .gap(px(10.))
            .pl(px(60.))
            .pr(px(24.))
            .py(px(8.))
            .when(joins_above, |r| r.child(spine(true)))
            .when(joins_below, |r| r.child(spine(false)))
            .child(dot)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .line_height(relative(1.3))
                    .children(node.relation.map(|relation| {
                        m3::text(div(), 12., 600.)
                            .text_color(relation_color(relation, p))
                            .child(relation.label())
                    }))
                    .child(m3::text(
                        m3::line(node.title.clone()),
                        if current { 16. } else { 15. },
                        if current { 600. } else { 400. },
                    ))
                    .child(
                        m3::text(div(), 13., 400.)
                            .text_color(s.on_surface_variant)
                            .child(node.detail.clone()),
                    ),
            )
            .children(finished_mark)
            .when(!current, |r| {
                r.on_click(cx.listener(move |this, _, _, cx| this.open(&id, cx)))
            })
            .into_any_element()
    }

    fn reference_row(
        &self,
        id: &str,
        title: &str,
        relation: Relation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = cx.scheme().clone();
        let target = id.to_owned();
        reference_line(
            gpui::ElementId::Name(format!("reference-{id}").into()),
            title.to_owned(),
            relation,
            None,
            &s,
        )
        .on_click(cx.listener(move |this, _, _, cx| this.open(&target, cx)))
        .into_any_element()
    }
}

/// A session the line does not show: the link mark, its title and relation.
fn reference_line(
    id: impl Into<gpui::ElementId>,
    title: String,
    relation: Relation,
    trailing: Option<&'static str>,
    s: &Scheme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .min_h(px(56.))
        .px(px(16.))
        .py(px(8.))
        .bg(s.surface_container)
        .flex()
        .items_center()
        .gap(px(12.))
        .active(|r| r.bg(s.surface_container_high))
        .child(m3::icon("link", 20., s.on_surface_variant))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .line_height(relative(1.35))
                .child(m3::text(m3::line(title), 15., 400.))
                .child(
                    m3::text(div(), 13., 400.)
                        .text_color(s.on_surface_variant)
                        .child(relation.label()),
                ),
        )
        .children(trailing.map(|glyph| m3::icon(glyph, 18., s.on_surface_variant)))
}
