//! The Sessions tab, from the desktop's left panel (`crates/shell/src/shell/sidebar.rs`,
//! `crates/shell/src/shell/render/mod.rs`): title bar tools, the `Pinned` +
//! `Projects` / `Chats` (or `Sessions`) bands with view customization, and
//! `New chat` floating over the tab bar with the project it starts in. The
//! left panel's Search, Inbox and Automations are tabs here.
use super::layout::{
    preview, recent_time, Badge, DelegationTail, ProjectGroup, RunState, SessionGroup,
    SessionListLayout, SessionListRow, Subline,
};
use super::search::{self, Row, Scope};
use super::sheets::{
    ArchiveSheet, CustomizeSheet, NewChatProjectSheet, OpenProjectSheet, ProjectMenu,
    SessionRowMenu,
};
use super::store::{self, Workspace};
use crate::screens::automations::future_relative_time;
use crate::screens::connecting::connecting_bar;
use crate::screens::inbox::pr_badge;
use crate::services::conversation::Relation;
use crate::services::projects::ProjectBadgeColor;
use crate::services::sessions::search_pattern;
use crate::services::ui_state::{SessionGroupMode, SessionListSection};
use crate::shell::tabs::covered_bottom;
use crate::shell::Route;
use crate::theme::{Palette, TextStyle, TextStyled, ThemeExt};
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::{glyphs, icon};
use crate::ui::{menu, search_field::bare_input, text_input::TextInput};
use chrono::{DateTime, Local, Utc};
use gpui::{
    canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, rgb, AnyElement,
    AnyView, App, Bounds, ClickEvent, Context, ElementId, Entity, Hsla, IntoElement, PathBuilder,
    Pixels, ScrollHandle, SharedString, Task, Window,
};
use server_contract::TaskId;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

const ROW_TITLE: TextStyle = TextStyle::new(15.5).weight(500.);
const NESTED_TITLE: TextStyle = TextStyle::new(14.5).weight(500.);
const ROW_SUBLINE: TextStyle = TextStyle::new(13.);
const SECTION_HEADER: TextStyle = TextStyle::new(13.).weight(600.);
const EMPTY_LIST: TextStyle = TextStyle::new(14.5);

/// How far a nested session's row moves in, room for the line's elbow.
const NEST_INDENT: f32 = 40.;

/// The space between the tab bar and the floating New chat button.
const NEW_CHAT_GAP: f32 = 12.;
/// What the floating New chat leaves free under the list's last row: the
/// button, the space around it and a margin.
const NEW_CHAT_HEIGHT: f32 = 46.;
const NEW_CHAT_CLEARANCE: f32 = NEW_CHAT_HEIGHT + NEW_CHAT_GAP + 24.;

type Anchors = Rc<RefCell<HashMap<String, Bounds<Pixels>>>>;

/// Grouping and relationship topology depend on workspace state and time,
/// but neither changes as the viewport scrolls. Marker positions do.
struct Sections {
    layout: SessionListLayout,
    order: Vec<String>,
    delegations: Vec<(String, Vec<String>)>,
    rows: RowsContext,
}

#[derive(Clone, Copy)]
enum RowTime {
    Updated(DateTime<Utc>),
    Scheduled(DateTime<Utc>),
}

impl RowTime {
    fn label(self, now: DateTime<Utc>) -> String {
        match self {
            Self::Updated(at) => recent_time(at, now),
            Self::Scheduled(at) => future_relative_time(at, now),
        }
    }
}

pub struct SessionListScreen {
    drawn_at: DateTime<Utc>,
    times: Vec<RowTime>,
    /// Kept while the tab is covered or another page stands in for the list,
    /// so the list comes back where it was.
    scroll: ScrollHandle,
    filter: Entity<TextInput>,
    pattern: Option<regex::Regex>,
    filter_scroll: ScrollHandle,
    watching_focus: bool,
    sections: Option<Rc<Sections>>,
    workspace: Entity<Workspace>,
    /// The marker of each row a line joins.
    anchors: Anchors,
    loading_more: HashSet<String>,
    _ticker: Task<()>,
}

impl SessionListScreen {
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        cx.observe(&workspace, |this, _, cx| {
            this.sections = None;
            cx.notify();
        })
        .detach();
        let filter = bare_input("Search sessions", cx);
        filter.update(cx, |input, _| {
            input.set_on_submit(|_, window, cx| window.blur(cx))
        });
        cx.observe(&filter, |this, input, cx| {
            this.pattern = search_pattern(input.read(cx).content());
            this.filter_scroll.set_offset(Default::default());
            cx.notify();
        })
        .detach();
        let connection = workspace.read(cx).connection.clone();
        cx.observe(&connection, |_, _, cx| cx.notify()).detach();
        // Relative times move on.
        let ticker = cx.spawn(async move |this, cx| loop {
            cx.background_executor()
                .timer(Duration::from_secs(30))
                .await;
            if this
                .update(cx, |this, cx| {
                    let now = Utc::now();
                    let new_day = this.drawn_at.with_timezone(&Local).date_naive()
                        != now.with_timezone(&Local).date_naive();
                    if new_day {
                        this.sections = None;
                    }
                    if this.workspace.read(cx).tab() == crate::shell::Tab::Sessions
                        && !this.covered(cx)
                        && (new_day
                            || this
                                .times
                                .iter()
                                .any(|time| time.label(this.drawn_at) != time.label(now)))
                    {
                        cx.notify();
                    }
                })
                .is_err()
            {
                return;
            }
        });
        Self {
            workspace,
            scroll: ScrollHandle::new(),
            filter,
            pattern: None,
            filter_scroll: ScrollHandle::new(),
            watching_focus: false,
            drawn_at: Utc::now(),
            times: Vec::new(),
            sections: None,
            anchors: Rc::default(),
            loading_more: HashSet::new(),
            _ticker: ticker,
        }
    }

    fn filtered(&self, pattern: &regex::Regex, cx: &Context<Self>) -> gpui::Div {
        let workspace = self.workspace.read(cx);
        let hits = search::ranked(
            workspace.held().filter(|s| {
                workspace.is_scratch(&s.project_id)
                    || workspace
                        .projects()
                        .open_projects
                        .iter()
                        .any(|p| p.id == s.project_id)
            }),
            |id| workspace.search_project(id),
            &workspace.preferences().viewed_at,
            Some(pattern),
            Scope::Sessions,
            None,
        );
        let n = hits.len();
        let query = self.filter.read(cx).content().trim().to_owned();
        let mut rows = div().flex().flex_col().child(menu::label(
            format!("{n} session{} in your list", if n == 1 { "" } else { "s" }),
            cx,
        ));
        for hit in hits {
            let id = hit.session.id.clone();
            rows = rows.child(
                search::session_row(&hit, Row::Compact, Some(pattern), workspace, cx).on_click(
                    cx.listener(move |this, _, window, cx| {
                        window.blur(cx);
                        this.workspace
                            .update(cx, |w, cx| w.open_session(&id, window, cx));
                    }),
                ),
            );
        }
        rows.child(
            search::action(
                "search-everywhere",
                "search",
                format!("Search everywhere for “{query}”"),
                cx,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                window.blur(cx);
                this.workspace.update(cx, |w, cx| {
                    w.pending_search = Some(query.clone());
                    w.select_tab(crate::shell::Tab::Search, cx);
                });
            })),
        )
    }

    fn covered(&self, cx: &App) -> bool {
        self.workspace
            .read(cx)
            .navigator()
            .is_some_and(|nav| nav.read(cx).root_is_covered())
    }

    fn present(&self, view: AnyView, tall: bool, cx: &mut App) {
        let sheets = self.workspace.read(cx).shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.present(view, tall, cx));
    }

    /// Top title bar: Agent status and Settings, at the trailing edge. The
    /// release notes and feedback open from Settings.
    fn title_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use crate::screens::system::{open_agent_status, open_settings};
        let system = self.workspace.read(cx).system.clone();
        let bar = div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(44.))
            .px(px(6.))
            .child(div().flex_1());
        let Some(system) = system else {
            return bar;
        };
        let (status, settings) = (system.clone(), system);
        bar.child(
            div()
                .debug_selector(|| "title-agent-status".into())
                .child(tool_button(
                    "agent-status",
                    "terminal",
                    18.,
                    cx,
                    move |_, _, cx| open_agent_status(&status, cx),
                )),
        )
        .child(
            div()
                .debug_selector(|| "title-settings".into())
                .child(tool_button(
                    "settings",
                    "settings",
                    18.,
                    cx,
                    move |_, window, cx| open_settings(&settings, None, window, cx),
                )),
        )
    }

    /// `New chat` over the tab bar, in reach wherever the list is scrolled:
    /// the project it starts in, then the button.
    fn new_chat_bar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let project = self
            .workspace
            .read(cx)
            .new_chat_project()
            .map_or_else(|| "No project".to_owned(), |project| project.name.clone());
        let chip = crate::ui::elevation::glass(
            div()
                .id("new-chat-project")
                .debug_selector(|| "new-chat-project".into())
                .h(px(40.))
                .max_w(px(168.))
                .px(px(12.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .rounded_full(),
            cx,
        )
        // A tap on the floating controls is theirs, not the row's under them.
        .block_mouse_except_scroll()
        .active(|s| s.opacity(0.7))
        .child(icon("folder", 15., p.t300))
        .child(
            div()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_style(TextStyle::new(14.).weight(500.))
                .text_color(p.fg)
                .child(project),
        )
        .child(icon("chevron-down", 13., p.t400))
        .on_click(cx.listener(|this, _, _, cx| {
            let view = NewChatProjectSheet::view(this.workspace.downgrade(), cx);
            this.present(view, false, cx);
        }));
        let button = div()
            .id("new-chat")
            .debug_selector(|| "new-chat".into())
            .h(px(NEW_CHAT_HEIGHT))
            .px(px(18.))
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .rounded_full()
            .bg(p.primary)
            .shadow(crate::ui::elevation::floating_shadow(cx))
            .text_style(TextStyle::new(15.).weight(600.))
            .text_color(p.primary_foreground)
            .whitespace_nowrap()
            .block_mouse_except_scroll()
            .active(|s| s.opacity(0.8))
            .child(icon("plus", 17., p.primary_foreground))
            .child("New chat")
            .on_click(cx.listener(|this, _, window, cx| {
                store::start_new_chat(&this.workspace, window, cx);
            }));
        div()
            .absolute()
            .left(px(16.))
            .right(px(16.))
            .bottom(covered_bottom(&window.insets()) + px(NEW_CHAT_GAP))
            .flex()
            .flex_row()
            .items_center()
            .justify_end()
            .gap(px(8.))
            .child(chip)
            .child(button)
    }

    fn sections(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = self.workspace.read(cx);
        let sections = self
            .sections
            .get_or_insert_with(|| {
                let layout = workspace.layout();
                let order = layout.apart(&workspace.related());
                let delegations = layout.delegations();
                let rows = RowsContext {
                    joined: delegations
                        .iter()
                        .flat_map(|(parent, kids)| kids.iter().chain([parent]))
                        .chain(&order)
                        .cloned()
                        .collect(),
                    anchors: self.anchors.clone(),
                };
                Rc::new(Sections {
                    layout,
                    order,
                    delegations,
                    rows,
                })
            })
            .clone();
        let layout = &sections.layout;
        let rows_context = &sections.rows;
        let collapsed = workspace.preferences().collapsed_sections.clone();
        let scratch = workspace
            .projects()
            .scratch_project_ids
            .iter()
            .cloned()
            .collect::<Vec<_>>();
        self.anchors.borrow_mut().clear();
        let mut column: Vec<AnyElement> = Vec::new();

        if !layout.pinned.is_empty() {
            let open = !collapsed.contains(&SessionListSection::Pinned);
            column.push(self.section_header(
                SessionListSection::Pinned,
                layout.count(SessionListSection::Pinned),
                open,
                false,
                layout.filtering,
                cx,
            ));
            if open {
                let rows: Vec<AnyElement> = layout
                    .pinned
                    .iter()
                    .map(|row| {
                        self.session_row(row, 10., true, true, rows_context, None, window, cx)
                    })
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

        if layout.group_mode == SessionGroupMode::Project {
            let open = !collapsed.contains(&SessionListSection::Projects);
            column.push(self.section_header(
                SessionListSection::Projects,
                layout.count(SessionListSection::Projects),
                open,
                true,
                layout.filtering,
                cx,
            ));
            if open {
                if layout.projects.is_empty() {
                    let body = if layout.filtering && layout.chats.is_empty() {
                        self.no_matches_line(12., cx)
                    } else if layout.filtering {
                        div().into_any_element()
                    } else {
                        empty_line(12., "No open projects", cx).into_any_element()
                    };
                    column.push(div().pt(px(2.)).child(body).into_any_element());
                } else {
                    let groups: Vec<AnyElement> = layout
                        .projects
                        .iter()
                        .map(|group| self.project_group(group, rows_context, window, cx))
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
            }

            if !(layout.filtering && layout.chats.is_empty()) {
                let open = !collapsed.contains(&SessionListSection::Chats);
                column.push(self.section_header(
                    SessionListSection::Chats,
                    layout.count(SessionListSection::Chats),
                    open,
                    false,
                    layout.filtering,
                    cx,
                ));
                if open {
                    let body = if layout.chats.is_empty() {
                        empty_line(12., "No chats", cx).into_any_element()
                    } else {
                        self.foldable_rows(
                            "chats".into(),
                            scratch,
                            &layout.chats,
                            2.,
                            10.,
                            false,
                            rows_context,
                            window,
                            cx,
                        )
                    };
                    column.push(div().pt(px(2.)).child(body).into_any_element());
                }
            }
        } else {
            let open = !collapsed.contains(&SessionListSection::Sessions);
            column.push(self.section_header(
                SessionListSection::Sessions,
                layout.count(SessionListSection::Sessions),
                open,
                true,
                layout.filtering,
                cx,
            ));
            if open {
                if layout.groups.is_empty() {
                    let body = if layout.filtering {
                        self.no_matches_line(12., cx)
                    } else {
                        empty_line(12., "No sessions", cx).into_any_element()
                    };
                    column.push(div().pt(px(2.)).child(body).into_any_element());
                } else {
                    let groups: Vec<AnyElement> = layout
                        .groups
                        .iter()
                        .map(|group| self.session_group(group, rows_context, window, cx))
                        .collect();
                    column.push(
                        div()
                            .pt(px(2.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .children(groups)
                            .into_any_element(),
                    );
                }
            }
        }

        let anchors = self.anchors.clone();
        let tree_color = cx.palette().grabber;
        div().relative().flex().flex_col().children(column).child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let anchors = anchors.borrow();
                    for (parent, kids) in &sections.delegations {
                        paint_delegation(&anchors, parent, kids, tree_color, window);
                    }
                    paint_relation(bounds, &anchors, &sections.order, window);
                },
            )
            .absolute()
            .inset_0(),
        )
    }

    /// Natural sentence-case section header (`Pinned`, `Projects`, `Chats`, `Sessions`)
    /// with disclosure chevron & collapsed count after the title, plus `Customize` and
    /// `Add project` actions on the primary band (`Projects` / `Sessions`).
    fn section_header(
        &self,
        section: SessionListSection,
        count: usize,
        open: bool,
        with_actions: bool,
        filtering: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.clone();
        div()
            .id(ElementId::Name(
                format!("section-{}", section.as_str()).into(),
            ))
            .mt(px(8.))
            .h(px(36.))
            .pl(px(10.))
            .pr(px(4.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .text_color(p.t300)
            .child(div().text_style(SECTION_HEADER).child(section.title()))
            .child(icon(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                13.5,
                p.t400,
            ))
            .when(!open && count > 0, |h| {
                h.child(
                    div()
                        .text_style(TextStyle::new(12.).weight(500.))
                        .text_color(p.t400)
                        .child(count.to_string()),
                )
            })
            .child(div().flex_1())
            .when(with_actions, |header| {
                let customize_ws = self.workspace.downgrade();
                let add_ws = self.workspace.downgrade();
                header
                    .child(
                        div()
                            .id("customize")
                            .size(px(36.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .active(|s| s.bg(p.pressed))
                            .child(glyphs::icon_badge(
                                icon(
                                    "list-filter",
                                    16.5,
                                    if filtering { p.primary } else { p.t300 },
                                )
                                .into_any_element(),
                                filtering.then_some(Badge::Completed),
                                16.5,
                                &p,
                                p.bg,
                            ))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                let view = CustomizeSheet::view(customize_ws.clone(), cx);
                                this.present(view, false, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("open-project")
                            .size(px(36.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .active(|s| s.bg(p.pressed))
                            .child(icon("folder-plus", 16.5, p.t300))
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                let view = OpenProjectSheet::view(add_ws.clone(), cx);
                                this.present(view, false, cx);
                            })),
                    )
            })
            .on_click(move |_, _, cx| workspace.update(cx, |w, cx| w.toggle_section(section, cx)))
            .into_any_element()
    }

    /// Project header with folder-colored `folder` / `folder-open` collapse toggle,
    /// project title opening `Home`, and trailing `archive` + `plus` controls.
    fn project_group(
        &mut self,
        group: &ProjectGroup,
        rows: &RowsContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let project = group.project.clone();
        let (open, has_archived) = {
            let workspace = self.workspace.read(cx);
            (
                !workspace.collapsed_projects.contains(&project.id),
                workspace.has_archived(&project.id),
            )
        };
        let id = project.id.clone();
        let folder_color: Hsla = ProjectBadgeColor::resolve(project.badge_color.as_deref())
            .map(|c| rgb(c).into())
            .unwrap_or(p.t300);
        let header = div()
            .id(ElementId::Name(format!("project-{id}").into()))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .min_h(px(44.))
            .pr(px(4.))
            .rounded(px(6.))
            .active(|s| s.bg(p.pressed))
            .child(
                div()
                    .id(ElementId::Name(format!("project-toggle-{id}").into()))
                    .w(px(38.))
                    .h(px(44.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .child(icon(
                        if open { "folder-open" } else { "folder" },
                        17.5,
                        folder_color,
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
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(44.))
                    .flex()
                    .items_center()
                    .text_style(TextStyle::new(15.5).weight(500.))
                    .text_color(p.t200)
                    .child(
                        div()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(project.name.clone()),
                    ),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("project-archive-{id}").into()))
                    .size(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .active(|s| s.bg(p.pressed))
                    .child(icon(
                        "archive",
                        15.5,
                        if has_archived { p.t300 } else { p.t400 },
                    ))
                    .on_click({
                        let id = id.clone();
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            let view =
                                ArchiveSheet::view(this.workspace.downgrade(), id.clone(), cx);
                            this.present(view, false, cx);
                        })
                    }),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("project-new-{id}").into()))
                    .size(px(36.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .active(|s| s.bg(p.pressed))
                    .child(icon("plus", 16.5, p.t300))
                    .on_click({
                        let id = id.clone();
                        let workspace = self.workspace.clone();
                        move |_, window, cx| {
                            cx.stop_propagation();
                            let route = Route::NewSession {
                                project_id: id.clone(),
                            };
                            store::push(&workspace.downgrade(), route, window, cx);
                        }
                    }),
            )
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
            Some(empty_line(20., "No chats", cx).into_any_element())
        } else {
            Some(self.foldable_rows(
                format!("project:{id}"),
                vec![id.clone()],
                &group.rows,
                0.,
                20.,
                false,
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

    /// Status / Date / None group under `Sessions`.
    fn session_group(
        &mut self,
        group: &SessionGroup,
        rows_context: &RowsContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let Some(title) = group.title.clone() else {
            let children: Vec<AnyElement> = group
                .rows
                .iter()
                .map(|row| self.session_row(row, 10., false, true, rows_context, None, window, cx))
                .collect();
            return div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(children)
                .into_any_element();
        };

        let key = group.key.clone();
        let open = !self.workspace.read(cx).collapsed_groups.contains(&key);
        let toggle_ws = self.workspace.clone();
        let toggle_key = key.clone();
        let header = div()
            .id(ElementId::Name(format!("session-group-{key}").into()))
            .min_h(px(38.))
            .px(px(10.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .rounded(px(6.))
            .active(|s| s.bg(p.pressed))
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
                    .text_style(TextStyle::new(14.).weight(500.))
                    .text_color(p.t200)
                    .child(title),
            )
            .child(
                div()
                    .text_style(TextStyle::new(12.).weight(500.))
                    .text_color(p.t400)
                    .child(group.rows.len().to_string()),
            )
            .on_click(move |_, _, cx| {
                toggle_ws.update(cx, |w, cx| w.toggle_session_group(&toggle_key, cx));
            });

        let body = open.then(|| {
            let children: Vec<AnyElement> = group
                .rows
                .iter()
                .map(|row| self.session_row(row, 18., false, true, rows_context, None, window, cx))
                .collect();
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(children)
                .into_any_element()
        });

        div()
            .flex()
            .flex_col()
            .child(header)
            .children(body)
            .into_any_element()
    }

    fn no_matches_line(&self, leading: f32, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.clone();
        div()
            .py(px(10.))
            .pl(px(leading))
            .pr(px(12.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_style(EMPTY_LIST)
                    .text_color(p.t400)
                    .child("No matching sessions"),
            )
            .child(
                div()
                    .id("reset-filters-inline")
                    .px(px(8.))
                    .py(px(3.))
                    .rounded(px(5.))
                    .bg(p.bg)
                    .border_1()
                    .border_color(p.border)
                    .active(|s| s.bg(p.pressed))
                    .text_style(TextStyle::new(12.5).weight(500.))
                    .text_color(p.primary)
                    .child("Reset")
                    .on_click(move |_, _, cx| {
                        workspace.update(cx, |w, cx| w.reset_filters(cx));
                    }),
            )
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
        show_project_origin: bool,
        context: &RowsContext,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let (unheld, focused, unfolded) = {
            let workspace = self.workspace.read(cx);
            (
                workspace.unheld(&project_ids),
                workspace.focused_session_id.clone(),
                workspace.unfolded_groups.contains(&key),
            )
        };
        let folded_preview = preview(rows, focused.as_deref(), unheld);
        let folded = folded_preview.hidden_count > 0 && !unfolded;
        // Unfolded with rows still on the host: offer those instead of folding.
        let more = if folded {
            folded_preview.hidden_count
        } else {
            unheld
        };
        let shown = if folded {
            folded_preview.visible.as_ref()
        } else {
            rows
        };
        // What waits on the user is never dimmed.
        let faded = shown
            .last()
            .filter(|row| folded && RunState::of(&row.session) != RunState::NeedsInput)
            .map(|row| row.session.id.clone());
        let mut children: Vec<AnyElement> = shown
            .iter()
            .map(|row| {
                let fade =
                    faded.as_deref() == Some(row.id()) && focused.as_deref() != Some(row.id());
                self.session_row(
                    row,
                    base_padding,
                    false,
                    show_project_origin,
                    context,
                    fade.then_some(p.bg),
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
                    .min_h(px(40.))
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

    /// Session row honoring `ShowOptions` (`updated_time`, `pull_request`,
    /// `branch`, `summary`) and scheduled automation `next_run_at`.
    #[allow(clippy::too_many_arguments)]
    fn session_row(
        &mut self,
        row: &SessionListRow,
        base_padding: f32,
        in_pinned: bool,
        show_project_origin: bool,
        context: &RowsContext,
        fade: Option<Hsla>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.read(cx);
        let session = &row.session;
        let show = workspace.preferences().show;
        let leading = workspace.leading_marker(session, true);
        let subline = workspace.subline(row, show_project_origin);
        let branch = show
            .branch
            .then(|| session.branch.clone())
            .flatten()
            .filter(|b| !b.is_empty());
        let pr = show.pull_request.then_some(session.merge_state).flatten();
        let focused = workspace.focused_session_id.as_deref() == Some(&session.id);
        let next_run = (!session.is_running)
            .then(|| session.id.parse::<TaskId>().ok())
            .flatten()
            .and_then(|id| workspace.automations.automation_for_session(id))
            .filter(|a| a.enabled && !a.completed)
            .and_then(|a| a.next_run_at);

        let id = session.id.clone();
        let marker = glyphs::leading_marker(
            &leading,
            16.,
            &p,
            if focused {
                blend(p.bg, p.pressed)
            } else {
                p.bg
            },
        );
        let anchors = context.anchors.clone();
        let anchor_id = id.clone();
        let joined = context.joined.contains(&id);
        let nested = row.depth > 0;
        let waiting = row.waiting_descendants;
        let updated = show.updated_time.then_some(match next_run {
            Some(next) => RowTime::Scheduled(next),
            None => RowTime::Updated(session.updated_at),
        });
        // A relation takes the line for itself, and a running session's time is now.
        let time = updated.filter(|_| {
            nested || !session.is_running && subline.as_ref().is_none_or(|s| s.relation().is_none())
        });
        let trailing: Option<AnyElement> = if waiting > 0 {
            Some(glyphs::waiting_dot(&p).into_any_element())
        } else if nested {
            Some(glyphs::session_state(RunState::of(session), 15., &p))
        } else if session.is_running {
            Some(glyphs::activity(session.awaiting_input, 16., &p))
        } else {
            None
        };
        let delegates = !in_pinned && row.descendant_count > 0;
        let disclosure = delegates.then(|| {
            let workspace = self.workspace.clone();
            let id = id.clone();
            div()
                .id(ElementId::Name(format!("kids-{id}").into()))
                .w(px(30.))
                .h(px(40.))
                .mr(px(-8.))
                .flex()
                .items_center()
                .justify_center()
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
        let mut facts: Vec<AnyElement> = Vec::new();
        facts.extend(subline.map(|subline| subline_fact(&subline, &p)));
        facts.extend(time.map(|time| {
            self.times.push(time);
            let time = time.label(self.drawn_at);
            div()
                .flex_none()
                .text_color(p.t400)
                .child(time)
                .into_any_element()
        }));
        if delegates {
            facts.push(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(3.))
                    .text_color(glyphs::relation_color(Relation::DelegatedTo, &p))
                    .child(relation_icon(Relation::DelegatedTo, &p))
                    .child(row.descendant_count.to_string())
                    .into_any_element(),
            );
        }
        if waiting > 0 {
            facts.push(
                div()
                    .flex_none()
                    .font_weight(gpui::FontWeight(600.))
                    .text_color(p.t200)
                    .child(needs_you(waiting))
                    .into_any_element(),
            );
        }
        let open_id = id.clone();
        let menu_id = id.clone();
        let line = div()
            .id(ElementId::Name(format!("session-{id}").into()))
            .debug_selector(|| format!("session-{id}"))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.))
            .min_h(px(44.))
            .py(px(if nested { 6. } else { 9. }))
            .pl(px(base_padding + NEST_INDENT * row.depth as f32))
            .pr(px(10.))
            .rounded(px(6.))
            .when(focused, |r| r.bg(p.pressed))
            .active(|s| s.bg(p.pressed))
            .child(
                div()
                    .relative()
                    .w(px(18.))
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(marker)
                    .when(joined, |m| {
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
                        div().flex().flex_row().items_center().gap(px(6.)).child(
                            div()
                                .min_w_0()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_style(if nested { NESTED_TITLE } else { ROW_TITLE })
                                .text_color(if session.has_title() { p.fg } else { p.t400 })
                                .child(SharedString::from(session.display_title().to_owned())),
                        ),
                    )
                    .when(!facts.is_empty(), |column| {
                        column.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(5.))
                                .text_style(ROW_SUBLINE)
                                .text_color(p.t300)
                                .children(facts.into_iter().enumerate().flat_map(|(n, fact)| {
                                    let dot = (n > 0)
                                        .then(|| div().flex_none().child("·").into_any_element());
                                    dot.into_iter().chain([fact])
                                })),
                        )
                    })
                    .when_some(branch, |column, branch_name| {
                        column.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .text_style(TextStyle::new(12.))
                                .text_color(p.t400)
                                .child(icon("git-branch", 11., p.t400))
                                .child(
                                    div()
                                        .min_w_0()
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .child(branch_name),
                                ),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .when_some(pr, |row, merge| row.child(pr_badge(merge, &p)))
                    .children(trailing)
                    .children(disclosure),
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
            }));
        if row.tails.is_empty() {
            return line.into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .child(line)
            .children(
                row.tails
                    .iter()
                    .map(|tail| self.delegation_tail(tail, base_padding, cx)),
            )
            .into_any_element()
    }

    /// `13 more · Cancelled` under a delegation's shown sessions.
    fn delegation_tail(
        &self,
        tail: &DelegationTail,
        base_padding: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let workspace = self.workspace.clone();
        let parent = tail.parent_id.clone();
        div()
            .id(ElementId::Name(format!("more-delegated-{parent}").into()))
            .min_h(px(36.))
            .flex()
            .items_center()
            .pl(px(base_padding + NEST_INDENT * tail.depth as f32))
            .text_style(ROW_SUBLINE)
            .text_color(p.t300)
            .active(|s| s.text_color(p.fg))
            .child(tail.label())
            .on_click(move |_, _, cx| {
                workspace.update(cx, |w, cx| w.toggle_finished_delegations(&parent, cx))
            })
            .into_any_element()
    }
}

/// `1 needs you`, `2 need you`.
pub fn needs_you(count: usize) -> String {
    format!("{count} {} you", if count == 1 { "needs" } else { "need" })
}

fn relation_icon(relation: Relation, p: &Palette) -> impl IntoElement {
    icon(
        glyphs::relation_mark(relation),
        12.,
        glyphs::relation_color(relation, p),
    )
}

/// The subline's own fact, cut with an ellipsis: a relation in its colour, else text.
fn subline_fact(subline: &Subline, p: &Palette) -> AnyElement {
    let relation = subline.relation();
    div()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .when_some(relation, |fact, relation| {
            fact.text_color(glyphs::relation_color(relation, p))
                .child(relation_icon(relation, p))
        })
        .child(
            div()
                .min_w_0()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .child(subline.text()),
        )
        .into_any_element()
}

struct RowsContext {
    /// The rows whose markers the lines need.
    joined: HashSet<String>,
    anchors: Anchors,
}

impl Render for SessionListScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        // Clipping the covered tab still lays out every row. The scroll handle
        // outlives the element so the first frame of a swipe back is in place.
        if self.covered(cx) {
            return div().size_full();
        }
        let focus = self.filter.read(cx).focus_handle();
        if !self.watching_focus {
            cx.on_focus(&focus, window, |_, _, cx| cx.notify()).detach();
            cx.on_blur(&focus, window, |_, _, cx| cx.notify()).detach();
            self.watching_focus = true;
        }
        self.times.clear();
        self.drawn_at = Utc::now();
        // Which screens of other modules exist is read once, with the window at hand.
        store::screens(&self.workspace.downgrade(), window, cx);
        let connected = self.workspace.read(cx).connection.read(cx).is_connected();
        let bar = if connected {
            self.title_bar(cx).into_any_element()
        } else {
            connecting_bar(cx).into_any_element()
        };
        // The keyboard is up for the search field: New chat waits below it.
        let typing = window.insets().ime.bottom > Pixels::ZERO;
        let floats_new_chat = !typing;
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(bar)
            .child(div().px(px(8.)).child(page_title("Sessions", cx)))
            .child(search::field(&self.filter, true, window, cx))
            .child(
                div()
                    .id("session-sections")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(if self.pattern.is_some() {
                        &self.filter_scroll
                    } else {
                        &self.scroll
                    })
                    .on_scroll(move |_, window, cx| {
                        if focus.is_focused(window) {
                            window.blur(cx)
                        }
                    })
                    .px(px(8.))
                    .when(typing, |d| d.mb(covered_bottom(&window.insets())))
                    .when(floats_new_chat, |d| {
                        d.pb(covered_bottom(&window.insets()) + px(NEW_CHAT_CLEARANCE))
                    })
                    .child(if let Some(pattern) = &self.pattern {
                        self.filtered(pattern, cx)
                    } else {
                        div().pt(px(2.)).child(self.sections(window, cx))
                    }),
            )
            .when(floats_new_chat, |screen| {
                // Fade the scrolling text before it reaches the translucent
                // project chip. Swipes still scroll the list underneath.
                let covered = covered_bottom(&window.insets()) + px(NEW_CHAT_GAP + NEW_CHAT_HEIGHT);
                screen
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .child(
                                div()
                                    .h(px(24.))
                                    .bg(crate::ui::elevation::page_fade(0., 1., cx)),
                            )
                            .child(div().h(covered).bg(p.bg).block_mouse_except_scroll()),
                    )
                    .child(self.new_chat_bar(window, cx))
            })
    }
}

/// A tab's large title, inside the tab's 8pt margin.
pub fn page_title(title: &'static str, cx: &App) -> impl IntoElement {
    div()
        .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
        .px(px(12.))
        .pt(px(4.))
        .pb(px(8.))
        .text_style(TextStyle::new(32.).weight(700.))
        .text_color(cx.palette().fg)
        .child(title)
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
fn empty_line(leading: f32, text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .py(px(8.))
        .pl(px(leading))
        .pr(px(12.))
        .text_style(EMPTY_LIST)
        .text_color(cx.palette().t400)
        .child(text)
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

/// The line from a delegator's marker down to each session listed under it.
fn paint_delegation(
    anchors: &HashMap<String, Bounds<Pixels>>,
    parent: &str,
    kids: &[String],
    color: Hsla,
    window: &mut Window,
) {
    let Some(marker) = anchors.get(parent) else {
        return;
    };
    let start = point(marker.center().x, marker.bottom() + px(4.));
    let stops: Vec<_> = kids.iter().filter_map(|id| stop(anchors, id)).collect();
    paint_connector(start.x, start, &stops, color, window);
}

/// The line between the focused session and its delegation neighbours that
/// nesting does not join (projects-panel relation lines), along the left edge.
fn paint_relation(
    bounds: Bounds<Pixels>,
    anchors: &HashMap<String, Bounds<Pixels>>,
    order: &[String],
    window: &mut Window,
) {
    let mut stops = order.iter().filter_map(|id| stop(anchors, id));
    let Some(start) = stops.next() else {
        return;
    };
    let rest: Vec<_> = stops.collect();
    paint_connector(
        bounds.origin.x + px(4.),
        start,
        &rest,
        connector_color(),
        window,
    );
}

/// Where a line meets a row: just left of its marker.
fn stop(anchors: &HashMap<String, Bounds<Pixels>>, id: &str) -> Option<gpui::Point<Pixels>> {
    let marker = anchors.get(id)?;
    Some(point(marker.origin.x - px(3.), marker.center().y))
}

/// A line from `start` along the vertical `rail`, turning off to each stop;
/// the turns at its ends are round.
fn paint_connector(
    rail: Pixels,
    start: gpui::Point<Pixels>,
    stops: &[gpui::Point<Pixels>],
    color: Hsla,
    window: &mut Window,
) {
    let Some((last, middle)) = stops.split_last() else {
        return;
    };
    // Avoid tessellating paths outside the scroll clip. Allow for the stroke.
    let clip = window.content_mask().bounds;
    if last.y + px(1.) < clip.top() || start.y - px(1.) > clip.bottom() {
        return;
    }
    let radius = ((last.y - start.y) / 2.).min(px(8.));
    let mut path = PathBuilder::stroke(px(1.5));
    path.move_to(start);
    if start.x != rail {
        path.line_to(point(rail + radius, start.y));
        path.curve_to(point(rail, start.y + radius), point(rail, start.y));
    }
    path.line_to(point(rail, last.y - radius));
    path.curve_to(point(rail + radius, last.y), point(rail, last.y));
    path.line_to(*last);
    for stop in middle {
        path.move_to(point(rail, stop.y));
        path.line_to(*stop);
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

fn connector_color() -> Hsla {
    let mut color: Hsla = rgb(0x0C6CBE).into();
    color.a = 0.6;
    color
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::sessions::layout::tests::session;
    use crate::services::projects::ProjectSummary;
    use crate::services::Client;
    use crate::shell::{Sheets, Shell, Toasts};
    use gpui::{size, TestAppContext};
    use mobile_link::client::testing::FakeDesk;
    use std::sync::Arc;

    fn projects() -> Vec<ProjectSummary> {
        ["app", "web", "docs"]
            .into_iter()
            .map(|name| ProjectSummary {
                id: name.into(),
                name: name.into(),
                path: format!("/acme/{name}"),
                is_git_repository: true,
                badge_color: None,
            })
            .collect()
    }

    #[gpui::test]
    fn new_chat_floats_over_the_tab_bar_wherever_the_list_is_scrolled(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|cx| {
            crate::theme::Theme::install_for_tests(cx);
            fluid_ui::init(fluid_ui::Appearance::Light, false, cx);
        });
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .expect("a runtime");
        let _entered = runtime.enter();
        let desk = FakeDesk::new();
        let link = desk.link(&desk.offer().device_token);
        link.start();
        let client = Client::new(link, runtime.handle().clone());
        let sessions = projects()
            .iter()
            .flat_map(|project| {
                (0..8).map(|i| session(&format!("{}-{i}", project.id), &project.id, "Review", i))
            })
            .collect();
        let (list, cx) = cx.add_window_view(move |_, cx| {
            let shell = Shell {
                sheets: cx.new(|_| Sheets::new(None)),
                toasts: cx.new(|_| Toasts::default()),
            };
            let defaults = Arc::new(crate::store::MemoryDefaults::default());
            let (system, _) =
                crate::screens::system::SystemContext::new(client.clone(), shell.clone(), defaults);
            let workspace = cx.new(|cx| {
                let mut w = Workspace::new(client.clone(), shell.clone(), cx);
                w.install_list_fixture(projects(), sessions);
                w.system = Some(system);
                w
            });
            SessionListScreen::new(workspace, cx)
        });
        cx.simulate_resize(size(px(402.), px(874.)));
        let draw = |cx: &mut gpui::VisualTestContext| {
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
        };
        // The title bar's tools are drawn once the desktop answers.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !list.read_with(cx, |list, cx| {
            list.workspace.read(cx).connection.read(cx).is_connected()
        }) {
            assert!(std::time::Instant::now() < deadline, "the desk connects");
            cx.run_until_parked();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        draw(cx);

        // The title bar keeps Agent status and Settings only, at its end.
        let status = cx.debug_bounds("title-agent-status").unwrap();
        let settings = cx.debug_bounds("title-settings").unwrap();
        assert_eq!(settings.left(), status.right());
        assert_eq!(settings.right(), px(402. - 6.));

        let button = cx.debug_bounds("new-chat").expect("New chat floats");
        let chip = cx.debug_bounds("new-chat-project").expect("its project");
        let insets = cx.update(|window, _| window.insets());
        assert_eq!(
            button.bottom(),
            px(874.) - covered_bottom(&insets) - px(NEW_CHAT_GAP)
        );
        assert_eq!(button.right(), px(402. - 16.));
        assert!(chip.right() <= button.left(), "the project comes first");
        assert_eq!(chip.center().y, button.center().y);

        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(200.), px(420.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-600.))),
            ..Default::default()
        });
        draw(cx);
        assert_eq!(
            cx.debug_bounds("new-chat"),
            Some(button),
            "it stays put as the list scrolls"
        );

        // At the end of the list, the last row clears the button.
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(200.), px(420.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-40_000.))),
            ..Default::default()
        });
        draw(cx);
        let rows: Vec<&'static str> = projects()
            .iter()
            .flat_map(|project| (0..8).map(move |i| format!("session-{}-{i}", project.id)))
            .map(|name| &*Box::leak(name.into_boxed_str()))
            .collect();
        let last = rows
            .iter()
            .filter_map(|name| cx.debug_bounds(name))
            .map(|row| row.bottom())
            .max()
            .expect("rows are drawn");
        assert!(last <= button.top(), "{last:?} clears {button:?}");

        // Back at the top, a tap on the project chip opens its sheet, not the
        // row under it.
        cx.simulate_event(gpui::ScrollEvent {
            position: gpui::point(px(200.), px(420.)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(40_000.))),
            ..Default::default()
        });
        draw(cx);
        assert_eq!(cx.debug_bounds("new-chat-project"), Some(chip));
        assert_eq!(cx.debug_bounds("new-chat"), Some(button));
        assert!(
            rows.iter()
                .filter_map(|name| cx.debug_bounds(name))
                .any(|row| row.contains(&chip.center()) && row.contains(&button.center())),
            "both floating controls have a session underneath"
        );
        // With a project selected the button routes directly to NewSession.
        // This fixture has no navigator, so only a stray row tap could focus a session.
        list.update(cx, |list, cx| {
            list.workspace
                .update(cx, |w, cx| w.set_new_chat_project(Some("web".into()), cx));
        });
        draw(cx);
        cx.simulate_click(button.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        list.update(cx, |list, cx| {
            list.workspace.update(cx, |w, cx| {
                assert_eq!(w.focused_session_id, None, "New chat shields the row");
                w.set_new_chat_project(None, cx);
            });
        });
        draw(cx);
        cx.simulate_click(chip.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        list.read_with(cx, |list, cx| {
            let workspace = list.workspace.read(cx);
            assert!(workspace.shell.sheets.read(cx).is_presented());
            assert_eq!(workspace.focused_session_id, None, "no session opens");
        });

        // The project chip picks where the chat starts.
        list.update(cx, |list, cx| {
            list.workspace.update(cx, |w, cx| {
                assert!(
                    w.new_chat_project().is_none(),
                    "a chat outside projects first"
                );
                w.set_new_chat_project(Some("web".into()), cx);
                assert_eq!(w.new_chat_project().map(|p| p.name.as_str()), Some("web"));
                w.set_new_chat_project(Some("gone".into()), cx);
                assert!(
                    w.new_chat_project().is_none(),
                    "a closed project is not offered"
                );
            })
        });
    }
}
