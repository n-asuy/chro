//! The left panel's customize menu: how sessions are grouped and ordered, what
//! a row shows, which sessions the list keeps, and two list-wide actions.
//!
//! The menu is one list of lines per level. Drawing, the pointer and the
//! keyboard all read that list, so they cannot disagree about what a row does.

use super::*;
use crate::remote_hosts::LocationLabel;
use crate::session_grouping::SessionGroupMode;
use crate::session_preferences::ProjectSortMode;
use crate::sidebar_view::{
    ChatOrder, CustomizeSubmenu, PullRequestFilter, ShowOption, StatusFilter,
};

const MENU_WIDTH: f32 = 232.0;
const SUBMENU_WIDTH: f32 = 224.0;
const ITEM_HEIGHT: f32 = 28.0;
const HEADING_HEIGHT: f32 = 24.0;
const SEPARATOR_HEIGHT: f32 = 9.0;
const PANEL_PADDING: f32 = 4.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CustomizeAction {
    Open(CustomizeSubmenu),
    Group(SessionGroupMode),
    ChatOrder(ChatOrder),
    ProjectSort(ProjectSortMode),
    Show(ShowOption),
    SessionIcons,
    NestDelegations,
    Status(StatusFilter),
    PullRequest(PullRequestFilter),
    Environment(String),
    ResetFilters,
    MarkAllRead,
    CollapseAll,
}

/// The menu while it is open. `focus` is the keyboard's row: an index into
/// the main lines, or into the open submenu's lines when `in_submenu`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SidebarCustomizeMenu {
    anchor: Point<Pixels>,
    submenu: Option<CustomizeSubmenu>,
    focus: usize,
    sub_focus: usize,
    in_submenu: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mark {
    None,
    /// One of a set: a check beside the chosen one.
    Radio(bool),
    /// On or off on its own: a checkbox.
    Check(bool),
}

#[derive(Clone, Debug)]
pub(super) struct Item {
    pub(super) label: SharedString,
    pub(super) glyph: Option<&'static str>,
    /// The current choice inside a submenu, shown muted on its row.
    pub(super) value: Option<SharedString>,
    /// A dot on a filter's row while it narrows the list.
    pub(super) narrowing: bool,
    pub(super) mark: Mark,
    pub(super) action: CustomizeAction,
}

#[derive(Clone, Debug)]
pub(super) enum Line {
    Heading { label: SharedString, reset: bool },
    Separator,
    Item(Item),
}

impl Line {
    fn height(&self) -> f32 {
        match self {
            Line::Heading { .. } => HEADING_HEIGHT,
            Line::Separator => SEPARATOR_HEIGHT,
            Line::Item(_) => ITEM_HEIGHT,
        }
    }

    fn item(&self) -> Option<&Item> {
        match self {
            Line::Item(item) => Some(item),
            _ => None,
        }
    }
}

fn item_indices(lines: &[Line]) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| line.item().map(|_| index))
        .collect()
}

/// The next item from `from` in `step` direction, wrapping around.
fn step_focus(lines: &[Line], from: usize, forward: bool) -> usize {
    let items = item_indices(lines);
    if items.is_empty() {
        return from;
    }
    let position = items.iter().position(|index| *index == from);
    let next = match (position, forward) {
        (None, _) => 0,
        (Some(position), true) => (position + 1) % items.len(),
        (Some(position), false) => position.checked_sub(1).unwrap_or(items.len() - 1),
    };
    items[next]
}

fn first_item(lines: &[Line]) -> usize {
    item_indices(lines).first().copied().unwrap_or(0)
}

fn item(
    label: impl Into<SharedString>,
    glyph: &'static str,
    mark: Mark,
    action: CustomizeAction,
) -> Line {
    Line::Item(Item {
        label: label.into(),
        glyph: Some(glyph),
        value: None,
        narrowing: false,
        mark,
        action,
    })
}

fn plain_item(label: impl Into<SharedString>, mark: Mark, action: CustomizeAction) -> Line {
    Line::Item(Item {
        label: label.into(),
        glyph: None,
        value: None,
        narrowing: false,
        mark,
        action,
    })
}

fn location_glyph(location: &LocationLabel) -> &'static str {
    location.icon()
}

/// The mark at the end of a menu item: a check beside the chosen one of a
/// set, or a checkbox for a setting that is on or off on its own.
pub(super) fn mark_element(mark: Mark) -> AnyElement {
    match mark {
        Mark::None => div().into_any_element(),
        Mark::Radio(chosen) => div()
            .flex_none()
            .size(px(14.0))
            .when(chosen, |slot| slot.child(icon("check", 13.0, p::text())))
            .into_any_element(),
        Mark::Check(on) => div()
            .flex_none()
            .size(px(14.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .border_1()
            .border_color(if on { p::blue() } else { p::card_border() })
            .when(on, |box_| {
                box_.bg(p::blue()).child(icon("check", 10.0, p::card_bg()))
            })
            .into_any_element(),
    }
}

impl ChroShell {
    pub(super) fn toggle_sidebar_customize(
        &mut self,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_sidebar_preview();
        self.sidebar_customize = match self.sidebar_customize {
            Some(_) => None,
            None => Some(SidebarCustomizeMenu {
                anchor,
                submenu: None,
                focus: first_item(&self.customize_main_lines(cx)),
                sub_focus: 0,
                in_submenu: false,
            }),
        };
        self.project_switcher_open = false;
        self.dismiss_command_palette_for_overlay(cx);
        self.tab_context_menu = None;
        self.sidebar_project_menu = None;
        self.session_menu = None;
        self.tooltip.clear();
        if self.sidebar_customize.is_some() {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    /// Every place a session can run that the list holds, this computer
    /// first; a location still picked in the filter stays listed so it can be
    /// cleared.
    fn customize_environments(&self, cx: &App) -> Vec<(String, LocationLabel)> {
        let mut seen = std::collections::BTreeMap::<String, LocationLabel>::new();
        seen.insert(
            crate::sidebar_view::environment_key(&LocationLabel::Computer),
            LocationLabel::Computer,
        );
        for task in self.sidebar_visible_tasks(cx).iter() {
            let location = self.session_environment(task.id);
            seen.insert(crate::sidebar_view::environment_key(&location), location);
        }
        for key in crate::sidebar_view::read_filters(&self.draft_ui_state).environment {
            seen.entry(key.clone()).or_insert_with(|| {
                LocationLabel::Host(key.strip_prefix("host:").unwrap_or(&key).to_owned())
            });
        }
        let rank = |location: &LocationLabel| match location {
            LocationLabel::Computer => 0,
            LocationLabel::Cloud => 1,
            LocationLabel::Host(_) => 2,
        };
        let mut environments = seen.into_iter().collect::<Vec<_>>();
        environments.sort_by(|(left_key, left), (right_key, right)| {
            rank(left)
                .cmp(&rank(right))
                .then_with(|| left_key.cmp(right_key))
        });
        environments
    }

    fn group_mode_label(&self, mode: SessionGroupMode) -> &'static str {
        self.text(match mode {
            SessionGroupMode::Project => T::SidebarGroupProject,
            SessionGroupMode::Status => T::SidebarGroupStatus,
            SessionGroupMode::Date => T::SidebarGroupUpdated,
            SessionGroupMode::Environment => T::SidebarGroupEnvironment,
            SessionGroupMode::None => T::SidebarGroupNone,
        })
    }

    pub(super) fn customize_main_lines(&self, cx: &App) -> Vec<Line> {
        let filters = crate::sidebar_view::read_filters(&self.draft_ui_state);
        let group_mode = crate::session_grouping::read_group_mode(&self.draft_ui_state);
        let opener = |label: &'static str,
                      glyph: &'static str,
                      submenu,
                      value: Option<SharedString>,
                      narrowing: bool| {
            Line::Item(Item {
                label: label.into(),
                glyph: Some(glyph),
                value,
                narrowing,
                mark: Mark::None,
                action: CustomizeAction::Open(submenu),
            })
        };
        let mut lines = vec![
            opener(
                self.text(T::SidebarGrouping),
                "layout-list",
                CustomizeSubmenu::Grouping,
                Some(self.group_mode_label(group_mode).into()),
                false,
            ),
            opener(
                self.text(T::SidebarOrdering),
                "arrow-down-up",
                CustomizeSubmenu::Ordering,
                None,
                false,
            ),
            opener(
                self.text(T::SidebarShow),
                "eye",
                CustomizeSubmenu::Show,
                None,
                false,
            ),
            Line::Separator,
            Line::Heading {
                label: self.text(T::SidebarFilters).into(),
                reset: filters.is_active(),
            },
            opener(
                self.text(T::SidebarFilterStatus),
                "circle",
                CustomizeSubmenu::Status,
                None,
                !filters.status.is_empty(),
            ),
            opener(
                self.text(T::SidebarFilterPullRequest),
                "git-pull-request",
                CustomizeSubmenu::PullRequest,
                None,
                !filters.pull_request.is_empty(),
            ),
        ];
        // Where sessions run only narrows anything once there is more than one
        // place.
        if self.customize_environments(cx).len() > 1 {
            lines.push(opener(
                self.text(T::SidebarFilterEnvironment),
                "server",
                CustomizeSubmenu::Environment,
                None,
                !filters.environment.is_empty(),
            ));
        }
        lines.push(Line::Separator);
        lines.push(item(
            self.text(T::SidebarMarkAllRead),
            "circle-check",
            Mark::None,
            CustomizeAction::MarkAllRead,
        ));
        if group_mode == SessionGroupMode::Project {
            lines.push(item(
                self.text(T::CollapseAllProjects),
                "chevrons-down-up",
                Mark::None,
                CustomizeAction::CollapseAll,
            ));
        }
        lines
    }

    pub(super) fn customize_submenu_lines(&self, submenu: CustomizeSubmenu, cx: &App) -> Vec<Line> {
        let filters = crate::sidebar_view::read_filters(&self.draft_ui_state);
        match submenu {
            CustomizeSubmenu::Grouping => {
                let current = crate::session_grouping::read_group_mode(&self.draft_ui_state);
                SessionGroupMode::ALL
                    .into_iter()
                    .map(|mode| {
                        item(
                            self.group_mode_label(mode),
                            match mode {
                                SessionGroupMode::Project => "folder",
                                SessionGroupMode::Status => "circle",
                                SessionGroupMode::Date => "clock",
                                SessionGroupMode::Environment => "server",
                                SessionGroupMode::None => "list",
                            },
                            Mark::Radio(mode == current),
                            CustomizeAction::Group(mode),
                        )
                    })
                    .collect()
            }
            CustomizeSubmenu::Ordering => {
                let chats = crate::sidebar_view::read_chat_order(&self.draft_ui_state);
                let projects = crate::session_preferences::read_sort_mode(&self.draft_ui_state);
                let mut lines = vec![Line::Heading {
                    label: self.text(T::SidebarOrderChats).into(),
                    reset: false,
                }];
                lines.extend(ChatOrder::ALL.into_iter().map(|order| {
                    item(
                        self.text(match order {
                            ChatOrder::Updated => T::SidebarOrderUpdated,
                            ChatOrder::Status => T::SidebarOrderStatus,
                        }),
                        match order {
                            ChatOrder::Updated => "clock",
                            ChatOrder::Status => "circle",
                        },
                        Mark::Radio(order == chats),
                        CustomizeAction::ChatOrder(order),
                    )
                }));
                lines.push(Line::Separator);
                lines.push(Line::Heading {
                    label: self.text(T::SidebarOrderProjects).into(),
                    reset: false,
                });
                lines.extend(ProjectSortMode::ALL.into_iter().map(|mode| {
                    plain_item(
                        self.text(match mode {
                            ProjectSortMode::Recent => T::SortProjectsRecent,
                            ProjectSortMode::NameAsc => T::SortProjectsAsc,
                            ProjectSortMode::NameDesc => T::SortProjectsDesc,
                        }),
                        Mark::Radio(mode == projects),
                        CustomizeAction::ProjectSort(mode),
                    )
                }));
                lines
            }
            CustomizeSubmenu::Show => {
                let show = crate::sidebar_view::read_show(&self.draft_ui_state);
                let toggle = |option: ShowOption, label| {
                    plain_item(
                        self.text(label),
                        Mark::Check(show.get(option)),
                        CustomizeAction::Show(option),
                    )
                };
                vec![
                    toggle(ShowOption::UpdatedTime, T::SidebarShowUpdatedTime),
                    toggle(ShowOption::PullRequest, T::SidebarShowPullRequest),
                    toggle(ShowOption::Environment, T::SidebarShowEnvironment),
                    toggle(ShowOption::Branch, T::SidebarShowBranch),
                    Line::Separator,
                    toggle(ShowOption::Summary, T::SidebarShowSummary),
                    plain_item(
                        self.text(T::SessionIconsCardTitle),
                        Mark::Check(crate::session_icons::enabled(&self.draft_ui_state)),
                        CustomizeAction::SessionIcons,
                    ),
                    plain_item(
                        self.text(T::NestDelegationsCardTitle),
                        Mark::Check(crate::session_preferences::nest_delegations(
                            &self.draft_ui_state,
                        )),
                        CustomizeAction::NestDelegations,
                    ),
                ]
            }
            CustomizeSubmenu::Status => StatusFilter::ALL
                .into_iter()
                .map(|status| {
                    let (label, glyph) = match status {
                        StatusFilter::NeedsInput => (T::StateNeedsInput, "pause"),
                        StatusFilter::Running => (T::StateRunning, "loader"),
                        StatusFilter::Unread => (T::SidebarFilterUnread, "circle-filled"),
                        StatusFilter::Failed => (T::StateFailed, "triangle-alert"),
                        StatusFilter::Pending => (T::StatePending, "circle"),
                        StatusFilter::Completed => (T::StateCompleted, "circle-check"),
                    };
                    item(
                        self.text(label),
                        glyph,
                        Mark::Check(filters.status.contains(&status)),
                        CustomizeAction::Status(status),
                    )
                })
                .collect(),
            CustomizeSubmenu::PullRequest => PullRequestFilter::ALL
                .into_iter()
                .map(|state| {
                    let (label, glyph) = match state {
                        PullRequestFilter::Open => (T::SessionPrOpen, "git-pull-request"),
                        PullRequestFilter::Merged => (T::SessionMerged, "git-pull-request-merged"),
                        PullRequestFilter::None => (T::SidebarFilterNoPullRequest, "circle-slash"),
                    };
                    item(
                        self.text(label),
                        glyph,
                        Mark::Check(filters.pull_request.contains(&state)),
                        CustomizeAction::PullRequest(state),
                    )
                })
                .collect(),
            CustomizeSubmenu::Environment => self
                .customize_environments(cx)
                .into_iter()
                .map(|(key, location)| {
                    item(
                        location.text(self.locale()),
                        location_glyph(&location),
                        Mark::Check(filters.environment.contains(&key)),
                        CustomizeAction::Environment(key),
                    )
                })
                .collect(),
        }
    }

    fn store_sidebar_ui_value(&mut self, key: &str, value: serde_json::Value) {
        self.draft_ui_state.insert(key.into(), value.clone());
        self.api.set_ui_value(key.into(), Some(value));
    }

    fn update_sidebar_filters(
        &mut self,
        change: impl FnOnce(&mut crate::sidebar_view::SidebarFilters),
    ) {
        let mut filters = crate::sidebar_view::read_filters(&self.draft_ui_state);
        change(&mut filters);
        self.store_sidebar_ui_value(crate::sidebar_view::FILTERS_STORAGE_KEY, filters.to_value());
    }

    /// Mark every unread session read, as opening each one would.
    fn mark_all_sessions_read(&mut self, cx: &App) {
        let unread = self
            .sessions
            .read(cx)
            .backend_tasks()
            .iter()
            .filter(|task| self.sidebar_task_unread(task, cx))
            .map(|task| task.id.to_string())
            .collect::<Vec<_>>();
        if unread.is_empty() {
            return;
        }
        let now = self
            .utc_now()
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let mut viewed = crate::session_read_state::read(&self.draft_ui_state);
        for task_id in unread {
            viewed.insert(task_id, now.clone());
        }
        self.store_sidebar_ui_value(
            crate::session_read_state::STORAGE_KEY,
            serde_json::to_value(viewed).expect("session read map is serializable"),
        );
    }

    pub(super) fn apply_customize_action(
        &mut self,
        action: CustomizeAction,
        cx: &mut Context<Self>,
    ) {
        match action {
            CustomizeAction::Open(submenu) => {
                if let Some(menu) = self.sidebar_customize.as_mut() {
                    menu.submenu = Some(submenu);
                }
            }
            CustomizeAction::Group(mode) => self.store_sidebar_ui_value(
                crate::session_grouping::STORAGE_KEY,
                serde_json::Value::String(mode.storage_value().into()),
            ),
            CustomizeAction::ChatOrder(order) => self.store_sidebar_ui_value(
                crate::sidebar_view::CHAT_ORDER_STORAGE_KEY,
                serde_json::Value::String(order.storage_value().into()),
            ),
            CustomizeAction::ProjectSort(mode) => self.store_sidebar_ui_value(
                crate::session_preferences::SORT_STORAGE_KEY,
                serde_json::Value::String(mode.storage_value().into()),
            ),
            CustomizeAction::Show(option) => {
                let show = crate::sidebar_view::read_show(&self.draft_ui_state).toggled(option);
                self.store_sidebar_ui_value(crate::sidebar_view::SHOW_STORAGE_KEY, show.to_value());
            }
            CustomizeAction::SessionIcons => {
                let shown = crate::session_icons::toggle(&self.draft_ui_state);
                self.store_sidebar_ui_value(
                    crate::session_icons::STORAGE_KEY,
                    serde_json::Value::Bool(shown),
                );
            }
            CustomizeAction::NestDelegations => self.toggle_nest_delegations(cx),
            CustomizeAction::Status(status) => {
                self.update_sidebar_filters(|filters| filters.toggle_status(status))
            }
            CustomizeAction::PullRequest(state) => {
                self.update_sidebar_filters(|filters| filters.toggle_pull_request(state))
            }
            CustomizeAction::Environment(key) => {
                self.update_sidebar_filters(|filters| filters.toggle_environment(key))
            }
            CustomizeAction::ResetFilters => self.store_sidebar_ui_value(
                crate::sidebar_view::FILTERS_STORAGE_KEY,
                crate::sidebar_view::SidebarFilters::default().to_value(),
            ),
            CustomizeAction::MarkAllRead => {
                self.mark_all_sessions_read(cx);
                self.sidebar_customize = None;
            }
            CustomizeAction::CollapseAll => {
                self.sidebar_customize = None;
                self.toggle_all_projects_collapsed(cx);
            }
        }
        cx.notify();
    }

    /// Keys while the menu is open. Up and down move within a level, right or
    /// return opens a submenu, left or escape steps back out.
    pub(super) fn handle_sidebar_customize_key(
        &mut self,
        key: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut menu) = self.sidebar_customize else {
            return false;
        };
        let main = self.customize_main_lines(cx);
        let sub = menu
            .submenu
            .map(|submenu| self.customize_submenu_lines(submenu, cx))
            .unwrap_or_default();
        let activate = |menu: &mut SidebarCustomizeMenu, lines: &[Line], index: usize| {
            lines
                .get(index)
                .and_then(Line::item)
                .map(|item| item.action.clone())
                .inspect(|action| {
                    if let CustomizeAction::Open(submenu) = action {
                        menu.submenu = Some(*submenu);
                        menu.in_submenu = true;
                    }
                })
        };
        let mut action = None;
        match key {
            "escape" => {
                if menu.in_submenu {
                    menu.in_submenu = false;
                } else {
                    self.sidebar_customize = None;
                    cx.notify();
                    return true;
                }
            }
            "up" | "arrowup" | "down" | "arrowdown" => {
                let forward = key.ends_with("down");
                if menu.in_submenu {
                    menu.sub_focus = step_focus(&sub, menu.sub_focus, forward);
                } else {
                    menu.focus = step_focus(&main, menu.focus, forward);
                    menu.submenu = main.get(menu.focus).and_then(Line::item).and_then(|item| {
                        match item.action {
                            CustomizeAction::Open(submenu) => Some(submenu),
                            _ => None,
                        }
                    });
                }
            }
            "right" | "arrowright" if !menu.in_submenu => {
                if let Some(CustomizeAction::Open(submenu)) = main
                    .get(menu.focus)
                    .and_then(Line::item)
                    .map(|item| item.action.clone())
                {
                    menu.submenu = Some(submenu);
                    menu.in_submenu = true;
                    menu.sub_focus = first_item(&self.customize_submenu_lines(submenu, cx));
                }
            }
            "left" | "arrowleft" if menu.in_submenu => menu.in_submenu = false,
            "enter" | "return" | "space" => {
                if menu.in_submenu {
                    let index = menu.sub_focus;
                    action = activate(&mut menu, &sub, index);
                } else {
                    let index = menu.focus;
                    let opened = activate(&mut menu, &main, index);
                    match opened {
                        Some(CustomizeAction::Open(submenu)) => {
                            menu.sub_focus = first_item(&self.customize_submenu_lines(submenu, cx));
                        }
                        other => action = other,
                    }
                }
            }
            _ => return false,
        }
        self.sidebar_customize = Some(menu);
        match action {
            Some(action) => self.apply_customize_action(action, cx),
            None => cx.notify(),
        }
        true
    }

    fn customize_line(
        &self,
        line: &Line,
        index: usize,
        in_submenu: bool,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match line {
            Line::Separator => div()
                .h(px(1.0))
                .mx(px(4.0))
                .my(px((SEPARATOR_HEIGHT - 1.0) / 2.0))
                .bg(p::card_border())
                .into_any_element(),
            Line::Heading { label, reset } => div()
                .h(px(HEADING_HEIGHT))
                .flex()
                .items_center()
                .px(px(8.0))
                .text_size(px(11.0))
                .text_color(p::quiet_text())
                .child(div().flex_1().child(label.clone()))
                .when(*reset, |heading| {
                    heading.child(
                        div()
                            .id("sidebar-customize-reset")
                            .cursor_pointer()
                            .text_color(p::blue())
                            .hover(|style| style.opacity(0.8))
                            .on_click(cx.surface_listener(
                                |shell, event: &ClickEvent, _window, cx| {
                                    if event.standard_click() {
                                        shell.apply_customize_action(
                                            CustomizeAction::ResetFilters,
                                            cx,
                                        );
                                    }
                                },
                            ))
                            .child(self.text(T::SidebarFiltersReset)),
                    )
                })
                .into_any_element(),
            Line::Item(item) => {
                let hover_action = item.action.clone();
                let click_action = item.action.clone();
                let opens = matches!(item.action, CustomizeAction::Open(_));
                let open = matches!(
                    (&item.action, self.sidebar_customize.and_then(|menu| menu.submenu)),
                    (CustomizeAction::Open(item_submenu), Some(open)) if *item_submenu == open
                );
                div()
                    .id((
                        if in_submenu {
                            "sidebar-customize-sub"
                        } else {
                            "sidebar-customize-item"
                        },
                        index,
                    ))
                    .h(px(ITEM_HEIGHT))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .cursor_pointer()
                    .when(focused || (!in_submenu && open), |row| row.bg(p::hover()))
                    .hover(|style| style.bg(p::hover()))
                    .on_hover(
                        cx.surface_listener(move |shell, hovered: &bool, _window, cx| {
                            if !*hovered {
                                return;
                            }
                            let Some(menu) = shell.sidebar_customize.as_mut() else {
                                return;
                            };
                            if in_submenu {
                                menu.sub_focus = index;
                                menu.in_submenu = true;
                            } else {
                                menu.focus = index;
                                menu.in_submenu = false;
                                menu.submenu = match hover_action {
                                    CustomizeAction::Open(submenu) => Some(submenu),
                                    _ => None,
                                };
                            }
                            cx.notify();
                        }),
                    )
                    .on_click(
                        cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                            if event.standard_click() {
                                shell.apply_customize_action(click_action.clone(), cx);
                            }
                        }),
                    )
                    .when_some(item.glyph, |row, glyph| {
                        row.child(icon(glyph, 14.0, p::icon_fg()))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .ellipsize()
                            .text_size(px(12.0))
                            .text_color(p::text())
                            .child(item.label.clone()),
                    )
                    .when_some(item.value.clone(), |row, value| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(px(11.5))
                                .text_color(p::quiet_text())
                                .child(value),
                        )
                    })
                    .when(item.narrowing, |row| {
                        row.child(div().flex_none().size(px(6.0)).rounded_full().bg(p::blue()))
                    })
                    .when(opens, |row| {
                        row.child(icon("chevron-right", 13.0, p::muted()))
                    })
                    .child(mark_element(item.mark))
                    .into_any_element()
            }
        }
    }

    fn customize_panel(
        &self,
        id: &'static str,
        lines: &[Line],
        width: f32,
        in_submenu: bool,
        focus: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rows = lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                self.customize_line(line, index, in_submenu, focus == Some(index), cx)
            })
            .collect::<Vec<_>>();
        div()
            .id(id)
            .w(px(width))
            .p(px(PANEL_PADDING))
            .flex()
            .flex_col()
            .rounded(px(8.0))
            .border_1()
            .border_color(p::card_border())
            .bg(p::card_bg())
            .on_click(|_event, _window, cx| cx.stop_propagation())
            .children(rows)
            .into_any_element()
    }

    pub(super) fn sidebar_customize_menu(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(menu) = self.sidebar_customize else {
            return div().into_any_element();
        };
        let main = self.customize_main_lines(cx);
        let height = main.iter().map(Line::height).sum::<f32>() + PANEL_PADDING * 2.0 + 2.0;
        let viewport = window.viewport_size();
        // Beside the left panel, level with the button that opened it.
        let placement = place_pointer_overlay(
            f32::from(viewport.width),
            f32::from(viewport.height),
            PANE_GAP + self.workspace.chrome.left_dock.width + 6.0,
            f32::from(menu.anchor.y) - 14.0,
            MENU_WIDTH,
            height,
        );
        let submenu = menu.submenu.map(|submenu| {
            let lines = self.customize_submenu_lines(submenu, cx);
            let opener = main
                .iter()
                .position(|line| {
                    matches!(line, Line::Item(Item { action: CustomizeAction::Open(open), .. }) if *open == submenu)
                })
                .unwrap_or(0);
            let top = PANEL_PADDING + main[..opener].iter().map(Line::height).sum::<f32>() - PANEL_PADDING;
            (lines, top)
        });
        div()
            .id("sidebar-customize-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .on_click(cx.surface_listener(|shell, _event, _window, cx| {
                shell.sidebar_customize = None;
                cx.notify();
            }))
            .child(
                div()
                    .absolute()
                    .left(px(placement.x))
                    .top(px(placement.y))
                    .child(self.customize_panel(
                        "sidebar-customize-menu",
                        &main,
                        MENU_WIDTH,
                        false,
                        (!menu.in_submenu).then_some(menu.focus),
                        cx,
                    ))
                    .when_some(submenu, |anchor, (lines, top)| {
                        anchor.child(
                            div()
                                .absolute()
                                .left(px(MENU_WIDTH - 2.0))
                                .top(px(top))
                                .child(self.customize_panel(
                                    "sidebar-customize-submenu",
                                    &lines,
                                    SUBMENU_WIDTH,
                                    true,
                                    menu.in_submenu.then_some(menu.sub_focus),
                                    cx,
                                )),
                        )
                    }),
            )
            .popup_motion(PopupSide::Right)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines() -> Vec<Line> {
        vec![
            plain_item("a", Mark::None, CustomizeAction::MarkAllRead),
            Line::Separator,
            Line::Heading {
                label: "Filters".into(),
                reset: false,
            },
            plain_item("b", Mark::None, CustomizeAction::ResetFilters),
            plain_item("c", Mark::None, CustomizeAction::CollapseAll),
        ]
    }

    #[test]
    fn focus_steps_over_headings_and_separators_and_wraps() {
        let lines = lines();
        assert_eq!(first_item(&lines), 0);
        assert_eq!(step_focus(&lines, 0, true), 3);
        assert_eq!(step_focus(&lines, 3, true), 4);
        assert_eq!(step_focus(&lines, 4, true), 0);
        assert_eq!(step_focus(&lines, 0, false), 4);
    }

    #[test]
    fn focus_on_a_vanished_row_restarts_at_the_first_item() {
        assert_eq!(step_focus(&lines(), 2, true), 0);
    }
}
