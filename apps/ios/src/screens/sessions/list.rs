//! The left panel as the app's root screen: the list tools, New chat, and
//! the Pinned / Projects / Chats sections (SwiftUI app:
//! Sessions/SessionListScreen.swift and SessionRowView.swift).
use super::layout::{preview, relative_time, ProjectGroup, SessionListRow};
use super::palette::SearchPalette;
use super::sheets::{ArchiveSheet, OpenProjectSheet, ProjectMenu, SessionRowMenu, SortSheet};
use super::store::{self, Workspace};
use crate::services::projects::ProjectBadgeColor;
use crate::services::ui_state::SessionListSection;
use crate::shell::Route;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::{glyphs, icon};
use chrono::Utc;
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, rgb, AnyElement,
    AnyView, App, Bounds, ClickEvent, Context, ElementId, Entity, Hsla, IntoElement, PathBuilder,
    Pixels, SharedString, Task, Window,
};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

pub const ROW_TITLE: TextStyle = TextStyle::new(16.);
pub const ROW_SUBLINE: TextStyle = TextStyle::new(13.5);
pub const ROW_TRAILING: TextStyle = TextStyle::new(15.);
const SECTION_HEADER: TextStyle = TextStyle::new(12.).weight(500.);
const EMPTY_LIST: TextStyle = TextStyle::new(15.);

type Anchors = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;

pub struct SessionListScreen {
    workspace: Entity<Workspace>,
    /// The marker of each related row, for the relation connector.
    anchors: Anchors,
    loading_more: HashSet<String>,
    _ticker: Task<()>,
}

impl SessionListScreen {
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        // Relative times move on.
        let ticker = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(30))
                .await;
            if this.update(cx, |_, cx| cx.notify()).is_err() {
                return;
            }
        });
        Self {
            workspace,
            anchors: Rc::default(),
            loading_more: HashSet::new(),
            _ticker: ticker,
        }
    }

    fn present(&self, view: AnyView, tall: bool, cx: &mut App) {
        let sheets = self.workspace.read(cx).shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.present(view, tall, cx));
    }

    /// `.lp-top`: the desktop title bar's version chip and tools, right-aligned.
    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::screens::system::{
            open_agent_status, open_feedback, open_release_notes, open_settings, version_chip_label,
        };
        let workspace = self.workspace.read(cx);
        let (Some(system), navigator) = (workspace.system.clone(), workspace.navigator()) else {
            return div();
        };
        let p = cx.palette().clone();
        let (status, feedback, settings) = (system.clone(), system.clone(), system);
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(40.))
            .px(px(6.))
            .child(div().flex_1())
            .when_some(navigator, |bar, navigator| {
                bar.child(
                    div()
                        .id("version-chip")
                        .h(px(32.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .text_style(TextStyle::new(12.5).weight(500.))
                        .text_color(p.t300)
                        .active(|s| s.bg(p.pressed))
                        .child(version_chip_label())
                        .on_click(move |_, window, cx| open_release_notes(&navigator, window, cx)),
                )
            })
            .child(tool_button(
                "agent-status",
                "terminal",
                18.,
                cx,
                move |_, _, cx| open_agent_status(&status, cx),
            ))
            .child(tool_button(
                "feedback",
                "message-square",
                18.,
                cx,
                move |_, _, cx| open_feedback(&feedback, cx),
            ))
            .child(tool_button(
                "settings",
                "settings",
                18.,
                cx,
                move |_, window, cx| open_settings(&settings, None, window, cx),
            ))
    }

    /// `.lp-head`: sort, collapse all, open another project, and search.
    fn list_tools(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.clone();
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(48.))
            .px(px(6.))
            .child(tool_button("sort", "arrow-down-up", 20., cx, {
                let workspace = workspace.clone();
                cx.listener(move |this, _, _, cx| {
                    let view = SortSheet::view(workspace.downgrade(), cx);
                    this.present(view, false, cx);
                })
            }))
            .child(tool_button("collapse-all", "chevrons-down-up", 20., cx, {
                let workspace = workspace.clone();
                move |_, _, cx| workspace.update(cx, |w, cx| w.toggle_all_projects(cx))
            }))
            .child(tool_button("open-project", "plus", 20., cx, {
                let workspace = workspace.clone();
                cx.listener(move |this, _, _, cx| {
                    let view = OpenProjectSheet::view(workspace.downgrade(), cx);
                    this.present(view, false, cx);
                })
            }))
            .child(div().flex_1())
            .child(tool_button("search", "search", 20., cx, {
                cx.listener(move |this, _, window, cx| {
                    let view = SearchPalette::view(this.workspace.downgrade(), window, cx);
                    this.present(view, true, cx);
                })
            }))
    }

    /// `.newchat`: opens New session on the hidden General project.
    fn new_chat(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.clone();
        div().px(px(8.)).pb(px(4.)).child(
            div()
                .id("new-chat")
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .h(px(48.))
                .px(px(12.))
                .rounded(px(6.))
                .text_color(p.t300)
                .active(|s| s.text_color(p.fg))
                .child(icon("square-pen", 19., p.t300))
                .child(div().text_style(TextStyle::new(16.)).child("New chat"))
                .on_click(move |_, window, cx| {
                    let target = workspace.downgrade();
                    workspace.update(cx, |w, cx| {
                        w.open_scratch_chat(
                            move |project_id, window, cx| {
                                store::push(&target, Route::NewSession { project_id }, window, cx);
                            },
                            window,
                            cx,
                        )
                    })
                }),
        )
    }

    fn sections(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.read(cx);
        let layout = workspace.layout();
        let related = workspace.related();
        let collapsed = workspace.preferences().collapsed_sections.clone();
        let scratch: Vec<String> = workspace
            .projects()
            .scratch_project_ids
            .iter()
            .cloned()
            .collect();
        let order: Vec<String> = layout
            .visible_order()
            .into_iter()
            .filter(|id| related.contains(id))
            .collect();
        self.anchors.borrow_mut().clear();
        let mut column: Vec<AnyElement> = Vec::new();
        let rows_context = RowsContext {
            related: related.clone(),
            anchors: self.anchors.clone(),
        };
        if !layout.pinned.is_empty() {
            let open = !collapsed.contains(&SessionListSection::Pinned);
            column.push(self.section_header(
                SessionListSection::Pinned,
                layout.pinned.len(),
                open,
                cx,
            ));
            if open {
                let rows: Vec<AnyElement> = layout
                    .pinned
                    .iter()
                    .map(|row| self.session_row(row, 10., true, &rows_context, None, window, cx))
                    .collect();
                column.push(
                    div()
                        .pt(px(2.))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(rows)
                        .into_any_element(),
                );
            }
        }
        let open = !collapsed.contains(&SessionListSection::Projects);
        column.push(self.section_header(
            SessionListSection::Projects,
            layout.projects.len(),
            open,
            cx,
        ));
        if open {
            let groups: Vec<AnyElement> = layout
                .projects
                .iter()
                .map(|group| self.project_group(group, &rows_context, window, cx))
                .collect();
            column.push(
                div()
                    .pt(px(2.))
                    .flex()
                    .flex_col()
                    .children(groups)
                    .into_any_element(),
            );
        }
        let open = !collapsed.contains(&SessionListSection::Chats);
        column.push(self.section_header(SessionListSection::Chats, layout.chats.len(), open, cx));
        if open {
            let body = if layout.chats.is_empty() {
                empty_line(12., cx).into_any_element()
            } else {
                self.foldable_rows(
                    "chats".into(),
                    scratch,
                    &layout.chats,
                    2.,
                    10.,
                    &rows_context,
                    window,
                    cx,
                )
            };
            column.push(div().pt(px(2.)).child(body).into_any_element());
        }
        let anchors = self.anchors.clone();
        div().relative().flex().flex_col().children(column).child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    paint_connector(bounds, &anchors.borrow(), &order, window)
                },
            )
            .absolute()
            .inset_0(),
        )
    }

    /// `.sec-h`: chevron, uppercase label, and the count while collapsed.
    fn section_header(
        &self,
        section: SessionListSection,
        count: usize,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.clone();
        div()
            .id(ElementId::Name(
                format!("section-{}", section.as_str()).into(),
            ))
            .mt(px(10.))
            .h(px(32.))
            .px(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .text_color(p.t400)
            .child(icon(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                14.,
                p.t400,
            ))
            .child(
                div()
                    .text_style(SECTION_HEADER)
                    .child(section.title().to_uppercase()),
            )
            .when(!open && count > 0, |h| {
                h.child(
                    div()
                        .text_style(TextStyle::new(12.).weight(500.))
                        .child(count.to_string()),
                )
            })
            .on_click(move |_, _, cx| workspace.update(cx, |w, cx| w.toggle_section(section, cx)))
            .into_any_element()
    }

    /// `.proj` and its rows.
    fn project_group(
        &mut self,
        group: &ProjectGroup,
        rows: &RowsContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let project = group.project.clone();
        let workspace = self.workspace.read(cx);
        let open = !workspace.collapsed_projects.contains(&project.id);
        let has_archived = workspace.has_archived(&project.id);
        let id = project.id.clone();
        let header = div()
            .id(ElementId::Name(format!("project-{id}").into()))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .min_h(px(44.))
            .pr(px(4.))
            .rounded(px(6.))
            .active(|s| s.bg(p.pressed))
            .child(
                div()
                    .id(ElementId::Name(format!("project-toggle-{id}").into()))
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        if open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        16.,
                        p.t400,
                    ))
                    .on_click({
                        let workspace = self.workspace.clone();
                        let id = id.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            workspace.update(cx, |w, cx| w.toggle_project(&id, cx));
                        }
                    }),
            )
            .when_some(
                ProjectBadgeColor::resolve(project.badge_color.as_deref()),
                |row, color| row.child(div().size(px(8.)).rounded_full().bg(rgb(color))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(44.))
                    .flex()
                    .items_center()
                    .text_style(TextStyle::new(16.))
                    .text_color(p.t200)
                    .child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(project.name.clone()),
                    ),
            )
            .when(has_archived, |row| {
                row.child(tool_button(
                    ElementId::Name(format!("project-archive-{id}").into()),
                    "archive",
                    16.,
                    cx,
                    {
                        let id = id.clone();
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            let view =
                                ArchiveSheet::view(this.workspace.downgrade(), id.clone(), cx);
                            this.present(view, false, cx);
                        })
                    },
                ))
            })
            .child(tool_button(
                ElementId::Name(format!("project-new-{id}").into()),
                "plus",
                16.,
                cx,
                {
                    let id = id.clone();
                    let workspace = self.workspace.clone();
                    move |_, window, cx| {
                        cx.stop_propagation();
                        let route = Route::NewSession {
                            project_id: id.clone(),
                        };
                        store::push(&workspace.downgrade(), route, window, cx);
                    }
                },
            ))
            .on_click({
                let workspace = self.workspace.clone();
                let id = id.clone();
                move |_, window, cx| {
                    let route = Route::Home {
                        project_id: id.clone(),
                    };
                    store::push(&workspace.downgrade(), route, window, cx);
                }
            })
            .on_aux_click(cx.listener({
                let id = id.clone();
                move |this, event: &ClickEvent, _, cx| {
                    if event.is_secondary() {
                        let view = ProjectMenu::view(this.workspace.downgrade(), id.clone(), cx);
                        this.present(view, false, cx);
                    }
                }
            }));
        let body = if !open {
            None
        } else if group.rows.is_empty() {
            Some(empty_line(20., cx).into_any_element())
        } else {
            Some(self.foldable_rows(
                format!("project:{id}"),
                vec![id.clone()],
                &group.rows,
                0.,
                20.,
                rows,
                window,
                cx,
            ))
        };
        div()
            .flex()
            .flex_col()
            .child(header)
            .children(body)
            .into_any_element()
    }

    /// A section's rows folded to the preview with "Show N more". Rows the
    /// host has not sent yet count as hidden; showing them asks for the next page.
    #[allow(clippy::too_many_arguments)]
    fn foldable_rows(
        &mut self,
        key: String,
        project_ids: Vec<String>,
        rows: &[SessionListRow],
        spacing: f32,
        base_padding: f32,
        context: &RowsContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.read(cx);
        let unheld = workspace.unheld(&project_ids);
        let focused = workspace.focused_session_id.clone();
        let folded_preview = preview(rows, focused.as_deref(), unheld);
        let unfolded = workspace.unfolded_groups.contains(&key);
        let folded = folded_preview.hidden_count > 0 && !unfolded;
        // Unfolded with rows still on the host: offer those instead of folding.
        let more = if folded {
            folded_preview.hidden_count
        } else {
            unheld
        };
        let shown: Vec<SessionListRow> = if folded {
            folded_preview.visible.clone()
        } else {
            rows.to_vec()
        };
        let faded = folded
            .then(|| shown.last().map(|r| r.session.id.clone()))
            .flatten();
        let mut children: Vec<AnyElement> = shown
            .iter()
            .map(|row| {
                let fade =
                    faded.as_deref() == Some(row.id()) && focused.as_deref() != Some(row.id());
                self.session_row(
                    row,
                    base_padding,
                    false,
                    context,
                    fade.then_some(p.muted),
                    window,
                    cx,
                )
            })
            .collect();
        if folded_preview.hidden_count > 0 {
            let loading = self.loading_more.contains(&key);
            let label = if more > 0 {
                format!("Show {more} more")
            } else {
                "Show fewer".to_owned()
            };
            children.push(
                div()
                    .id(ElementId::Name(format!("fold-{key}").into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .min_h(px(44.))
                    .pl(px(base_padding))
                    .text_color(p.t400)
                    .active(|s| s.text_color(p.t200))
                    .child(div().w(px(18.)).flex().justify_center().child(icon(
                        if more > 0 { "arrow-down" } else { "arrow-up" },
                        14.,
                        p.t400,
                    )))
                    .child(div().text_style(EMPTY_LIST).child(label))
                    .when(!loading, |row| {
                        row.on_click(cx.listener(move |this, _, _, cx| {
                            this.show_more_or_fewer(
                                key.clone(),
                                project_ids.clone(),
                                unheld,
                                unfolded,
                                cx,
                            )
                        }))
                    })
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(spacing))
            .children(children)
            .into_any_element()
    }

    fn show_more_or_fewer(
        &mut self,
        key: String,
        project_ids: Vec<String>,
        unheld: usize,
        unfolded: bool,
        cx: &mut Context<Self>,
    ) {
        if unheld == 0 {
            self.workspace
                .update(cx, |w, cx| w.toggle_unfolded(&key, cx));
            return;
        }
        if !unfolded {
            self.workspace
                .update(cx, |w, cx| w.toggle_unfolded(&key, cx));
        }
        self.loading_more.insert(key.clone());
        let task = self
            .workspace
            .update(cx, |w, cx| w.show_more(project_ids, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading_more.remove(&key);
                if let Err(error) = result {
                    this.workspace.update(cx, |w, cx| {
                        w.toast("Failed to load sessions", Some(error.message), cx)
                    });
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// `.srow`: marker, title (with the delegation count), subline, and the
    /// trailing time or activity glyph. `fade` covers a folded section's last
    /// row with the panel colour, as the desktop fades it out.
    #[allow(clippy::too_many_arguments)]
    fn session_row(
        &self,
        row: &SessionListRow,
        base_padding: f32,
        in_pinned: bool,
        context: &RowsContext,
        fade: Option<Hsla>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.read(cx);
        let session = &row.session;
        let leading = workspace.leading_marker(session, true);
        let subline = workspace.subline(row, in_pinned);
        let focused = workspace.focused_session_id.as_deref() == Some(&session.id);
        let id = session.id.clone();
        let marker = glyphs::leading_marker(
            &leading,
            16.,
            &p,
            if focused {
                blend(p.muted, p.pressed)
            } else {
                p.muted
            },
        );
        let anchors = context.anchors.clone();
        let anchor_id = id.clone();
        let related = context.related.contains(&id);
        let trailing: AnyElement = if session.is_running {
            glyphs::activity(session.awaiting_input, 16., &p)
        } else if row.hidden_needs_input {
            icon("pause", 16., p.primary).into_any_element()
        } else {
            div()
                .text_style(ROW_TRAILING)
                .text_color(p.t400)
                .child(relative_time(session.updated_at, Utc::now()))
                .into_any_element()
        };
        let delegation = (!in_pinned && row.descendant_count > 0).then(|| {
            let workspace = self.workspace.clone();
            let id = id.clone();
            div()
                .id(ElementId::Name(format!("kids-{id}").into()))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(1.))
                .h(px(22.))
                .pl(px(7.))
                .pr(px(4.))
                .text_color(p.t400)
                .child(
                    div()
                        .text_style(ROW_SUBLINE)
                        .child(row.descendant_count.to_string()),
                )
                .child(icon(
                    if row.expanded {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    14.,
                    p.t400,
                ))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    workspace.update(cx, |w, cx| w.toggle_delegation(&id, cx));
                })
        });
        let open_id = id.clone();
        let menu_id = id.clone();
        div()
            .id(ElementId::Name(format!("session-{id}").into()))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .min_h(px(56.))
            .py(px(8.))
            .pl(px(base_padding + 16. * row.depth as f32))
            .pr(px(12.))
            .rounded(px(6.))
            .when(focused, |r| r.bg(p.pressed))
            .active(|s| s.bg(p.pressed))
            .child(
                div()
                    .relative()
                    .w(px(18.))
                    .flex()
                    .justify_center()
                    .child(marker)
                    .when(related, |m| {
                        m.child(
                            canvas(
                                move |bounds, _, _| {
                                    anchors.borrow_mut().insert(anchor_id.clone(), bounds);
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0(),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_style(ROW_TITLE)
                                    .text_color(if session.has_title() { p.fg } else { p.t400 })
                                    .child(SharedString::from(session.display_title().to_owned())),
                            )
                            .children(delegation),
                    )
                    .when_some(subline, |column, subline| {
                        column.child(
                            div()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_style(ROW_SUBLINE)
                                .text_color(p.t400)
                                .child(subline.text()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(trailing),
            )
            .when_some(fade, |row, color| {
                let mut top = color;
                top.a = 0.45;
                let mut bottom = color;
                bottom.a = 0.8;
                row.child(div().absolute().inset_0().bg(linear_gradient(
                    180.,
                    linear_color_stop(top, 0.),
                    linear_color_stop(bottom, 1.),
                )))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                let id = open_id.clone();
                this.workspace
                    .update(cx, |w, cx| w.open_session(&id, window, cx));
            }))
            .on_aux_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.is_secondary() {
                    let view =
                        SessionRowMenu::view(this.workspace.downgrade(), menu_id.clone(), cx);
                    this.present(view, false, cx);
                }
            }))
            .into_any_element()
    }
}

struct RowsContext {
    related: HashSet<String>,
    anchors: Anchors,
}

impl Render for SessionListScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        // Which screens of other modules exist is read once, with the window at hand.
        store::screens(&self.workspace.downgrade(), window, cx);
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.muted)
            .child(self.title_bar(cx))
            .child(self.list_tools(cx))
            .child(self.new_chat(cx))
            .child(
                div()
                    .id("session-sections")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.))
                    .pb(px(40.))
                    .child(self.sections(window, cx)),
            )
    }
}

/// `.ib` at a given glyph size: 44×44 in tertiary text.
pub fn tool_button(
    id: impl Into<ElementId>,
    name: &'static str,
    size: f32,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .id(id)
        .size(px(44.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .active(|s| s.bg(p.pressed))
        .child(icon(name, size, p.t300))
        .on_click(on_click)
}

/// `.empty-l`
fn empty_line(leading: f32, cx: &App) -> impl IntoElement {
    div()
        .py(px(8.))
        .pl(px(leading))
        .pr(px(12.))
        .text_style(EMPTY_LIST)
        .text_color(cx.palette().t400)
        .child("No chats")
}

/// `pressed` laid over `base`: the colour behind a focused row.
fn blend(base: Hsla, over: Hsla) -> Hsla {
    let (b, o) = (base.to_rgb(), over.to_rgb());
    let mix = |x: f32, y: f32| x * (1. - over.a) + y * over.a;
    gpui::Rgba {
        r: mix(b.r, o.r),
        g: mix(b.g, o.g),
        b: mix(b.b, o.b),
        a: 1.,
    }
    .into()
}

/// The connector between the focused session and its delegation neighbours
/// (projects-panel relation lines): from each marker left to a shared rail.
fn paint_connector(
    bounds: Bounds<Pixels>,
    anchors: &HashMap<String, Bounds<Pixels>>,
    order: &[String],
    window: &mut Window,
) {
    let points: Vec<_> = order
        .iter()
        .filter_map(|id| anchors.get(id))
        .map(|b| point(b.origin.x - px(3.), b.origin.y + b.size.height / 2.))
        .collect();
    if points.len() < 2 {
        return;
    }
    let rail = bounds.origin.x + px(4.);
    let (top, bottom) = (points[0], points[points.len() - 1]);
    let half = (bottom.y - top.y) / 2.;
    let radius = if half < px(6.) { half } else { px(6.) };
    let mut path = PathBuilder::stroke(px(1.25));
    path.move_to(top);
    path.line_to(point(rail + radius, top.y));
    path.curve_to(point(rail, top.y + radius), point(rail, top.y));
    path.line_to(point(rail, bottom.y - radius));
    path.curve_to(point(rail + radius, bottom.y), point(rail, bottom.y));
    path.line_to(bottom);
    for middle in &points[1..points.len() - 1] {
        path.move_to(point(rail, middle.y));
        path.line_to(*middle);
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, connector_color());
    }
}

fn connector_color() -> Hsla {
    let mut color: Hsla = rgb(0x0C6CBE).into();
    color.a = 0.6;
    color
}
