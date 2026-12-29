//! The session list's sheets: the sort, the project New chat starts in,
//! "Open another project", a project's archive, a project's menu and colour,
//! and a session row's menu (the desktop's context menus).
use super::layout::{relative_time, session_icon, SESSION_ICONS};
use super::list::tool_button;
use super::removal::text as removal_text;
use super::store::{self, Workspace};
use crate::services::projects::{ProjectBadgeColor, ProjectSummary};
use crate::services::sessions::{ArchivedSession, ContinuationCheckout, SessionSummary};
use crate::services::ui_state::{
    ChatOrder, PullRequestFilter, SessionGroupMode, SessionSortMode, ShowOption, StatusFilter,
};
use crate::shell::{FolderPickerContext, Route};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::menu::{self, MenuChoice, MenuRow};
use crate::ui::text_input::TextInput;
use crate::ui::{glyphs, icon, sheet_header};
use chrono::Utc;
use gpui::{
    div, prelude::*, px, rgb, AnyElement, AnyView, App, Context, ElementId, Entity, IntoElement,
    Task, WeakEntity, Window,
};
use std::time::Duration;

fn dismiss(workspace: &WeakEntity<Workspace>, cx: &mut App) {
    if let Some(workspace) = workspace.upgrade() {
        let sheets = workspace.read(cx).shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
    }
}

/// The list's sort: the desktop's titled dropdown, the current order checked.
pub struct SortSheet {
    workspace: WeakEntity<Workspace>,
}

impl SortSheet {
    pub fn view(workspace: WeakEntity<Workspace>, cx: &mut App) -> AnyView {
        cx.new(|cx| {
            if let Some(entity) = workspace.upgrade() {
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            }
            Self { workspace }
        })
        .into()
    }
}

impl Render for SortSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self
            .workspace
            .upgrade()
            .map(|w| w.read(cx).preferences().sort_mode)
            .unwrap_or_default();
        let rows: Vec<AnyElement> = SessionSortMode::ALL
            .into_iter()
            .map(|mode| {
                MenuChoice::new(
                    ElementId::Name(format!("sort-{}", mode.as_str()).into()),
                    mode.label(),
                )
                .checked(mode == current)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.workspace
                        .update(cx, |w, cx| w.set_sort_mode(mode, cx))
                        .ok();
                    dismiss(&this.workspace, cx);
                }))
                .into_any_element()
            })
            .collect();
        let close = cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx));
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header("Sort", close, cx))
            .child(menu::menu(rows))
    }
}

/// Where New chat starts: the open projects, the chosen one checked, then a
/// chat outside any project.
pub struct NewChatProjectSheet {
    workspace: WeakEntity<Workspace>,
}

impl NewChatProjectSheet {
    pub fn view(workspace: WeakEntity<Workspace>, cx: &mut App) -> AnyView {
        cx.new(|cx| {
            if let Some(entity) = workspace.upgrade() {
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            }
            Self { workspace }
        })
        .into()
    }

    fn choose(&self, project_id: Option<String>, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |w, cx| w.set_new_chat_project(project_id, cx))
            .ok();
        dismiss(&self.workspace, cx);
    }
}

impl Render for NewChatProjectSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div();
        };
        let (projects, chosen): (Vec<ProjectSummary>, Option<String>) = {
            let workspace = workspace.read(cx);
            (
                workspace.new_chat_projects().cloned().collect(),
                workspace
                    .new_chat_project()
                    .map(|project| project.id.clone()),
            )
        };
        let rows: Vec<AnyElement> = projects
            .into_iter()
            .map(|project| {
                let checked = chosen.as_deref() == Some(project.id.as_str());
                let id = project.id.clone();
                MenuChoice::new(
                    ElementId::Name(format!("new-chat-project-{}", project.id).into()),
                    project.name,
                )
                .icon("folder")
                .checked(checked)
                .on_click(cx.listener(move |this, _, _, cx| this.choose(Some(id.clone()), cx)))
                .into_any_element()
            })
            .chain([MenuChoice::new("new-chat-project-none", "No project")
                .icon("message-square")
                .checked(chosen.is_none())
                .on_click(cx.listener(|this, _, _, cx| this.choose(None, cx)))
                .into_any_element()])
            .collect();
        let close = cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx));
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header("New chat in", close, cx))
            .child(menu::menu(rows))
    }
}

/// "Open another project": up to five recent projects, then New workspace.
pub struct OpenProjectSheet {
    workspace: WeakEntity<Workspace>,
    pending: Option<String>,
}

impl OpenProjectSheet {
    pub fn view(workspace: WeakEntity<Workspace>, cx: &mut App) -> AnyView {
        cx.new(|cx| {
            if let Some(entity) = workspace.upgrade() {
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            }
            Self {
                workspace,
                pending: None,
            }
        })
        .into()
    }

    fn open(&mut self, project: ProjectSummary, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        self.pending = Some(project.id.clone());
        cx.notify();
        let projects = workspace.read(cx).services.projects.clone();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = projects.open_workspace(&project.path, Utc::now()).await;
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| match result {
                    Ok(opened) => {
                        dismiss(&this.workspace, cx);
                        let route = Route::Home {
                            project_id: opened.id,
                        };
                        store::reset(&this.workspace, vec![route], window, cx);
                    }
                    Err(error) => {
                        this.pending = None;
                        this.workspace
                            .update(cx, |w, cx| {
                                w.toast("Failed to open project", Some(error.message), cx)
                            })
                            .ok();
                        cx.notify();
                    }
                })
                .ok();
            });
        })
        .detach();
    }
}

impl Render for OpenProjectSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let recents: Vec<ProjectSummary> = self
            .workspace
            .upgrade()
            .map(|w| {
                w.read(cx)
                    .projects()
                    .recents
                    .iter()
                    .take(5)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let mut rows: Vec<AnyElement> = Vec::new();
        if recents.is_empty() {
            rows.push(
                div()
                    .min_h(px(48.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .text_style(TextStyle::new(13.))
                    .text_color(p.t300)
                    .child("No recent projects")
                    .into_any_element(),
            );
        }
        for (index, project) in recents.into_iter().enumerate() {
            let pending = self.pending.as_deref() == Some(project.id.as_str());
            let (name, path) = (project.name.clone(), project.path.clone());
            rows.push(
                MenuRow::new(ElementId::Name(format!("recent-{index}").into()))
                    .enabled(self.pending.is_none())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open(project.clone(), window, cx)
                    }))
                    .when(pending, |row| {
                        row.child(fluid_ui::spinner::spinner(p.t300, 15.))
                    })
                    .child(menu::two_line(name, path, cx))
                    .into_any_element(),
            );
        }
        rows.push(menu::separator(cx).into_any_element());
        rows.push(
            MenuChoice::new("new-workspace", "New workspace")
                .icon("plus")
                .on_click(cx.listener(|this, _, window, cx| {
                    dismiss(&this.workspace, cx);
                    let route = Route::FolderPicker(FolderPickerContext::OpenProject);
                    store::push(&this.workspace, route, window, cx);
                }))
                .into_any_element(),
        );
        let close = cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx));
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header("Open another project", close, cx))
            .child(menu::menu(rows))
    }
}

/// A project's archived sessions, searchable, each with Restore and Delete.
/// The host searches and sends them a page at a time; the next page loads at the end.
pub struct ArchiveSheet {
    workspace: WeakEntity<Workspace>,
    project_id: Option<String>,
    input: Entity<TextInput>,
    query: String,
    archived: Vec<ArchivedSession>,
    total: usize,
    load: Option<Task<()>>,
    /// The next page on its way.
    paging: Option<Task<()>>,
}

impl ArchiveSheet {
    pub fn view(workspace: WeakEntity<Workspace>, project_id: String, cx: &mut App) -> AnyView {
        Self::search(workspace, Some(project_id), String::new(), cx)
    }

    pub(super) fn search(
        workspace: WeakEntity<Workspace>,
        project_id: Option<String>,
        query: String,
        cx: &mut App,
    ) -> AnyView {
        let input = TextInput::build(cx, "Search...");
        input.update(cx, |input, cx| input.set_content(query.clone(), cx));
        input.update(cx, |input, _| input.set_bare(true));
        cx.new(|cx| {
            cx.observe(&input, |this: &mut Self, input, cx| {
                let query = input.read(cx).content().trim().to_owned();
                if query != this.query {
                    this.paging = None;
                    this.archived.clear();
                    this.total = 0;
                    this.query = query;
                    this.load(true, cx);
                }
            })
            .detach();
            if let Some(entity) = workspace.upgrade() {
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            }
            let mut sheet = Self {
                workspace,
                project_id,
                input,
                query,
                archived: Vec::new(),
                total: 0,
                load: None,
                paging: None,
            };
            sheet.load(false, cx);
            sheet
        })
        .into()
    }

    /// The first page for the query; `settle` waits for the typing to stop.
    fn load(&mut self, settle: bool, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let sessions = workspace.read(cx).services.sessions.clone();
        let (project, query) = (self.project_id.clone(), self.query.clone());
        self.load = Some(cx.spawn(async move |this, cx| {
            if settle && !query.is_empty() {
                cx.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
            }
            let Ok(page) = sessions.archived(project.as_deref(), &query, 0).await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.archived = page.sessions;
                this.total = page.total;
                cx.notify();
            })
            .ok();
        }));
    }

    fn load_next_page(&mut self, cx: &mut Context<Self>) {
        if self.archived.len() >= self.total || self.paging.is_some() {
            return;
        }
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let sessions = workspace.read(cx).services.sessions.clone();
        let (project, query, offset) = (
            self.project_id.clone(),
            self.query.clone(),
            self.archived.len(),
        );
        self.paging = Some(cx.spawn(async move |this, cx| {
            let page = sessions.archived(project.as_deref(), &query, offset).await;
            this.update(cx, |this, cx| {
                this.paging = None;
                if let Ok(page) = page {
                    if this.archived.len() == offset {
                        this.archived.extend(page.sessions);
                        this.total = page.total;
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn restore(&mut self, session_id: String, cx: &mut Context<Self>) {
        let Ok(task) = self
            .workspace
            .update(cx, |w, cx| w.restore_from_archive(session_id, cx))
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            if !task.await {
                return;
            }
            this.update(cx, |this, cx| this.load(false, cx)).ok();
        })
        .detach();
    }
}

impl Render for ArchiveSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let deleting: Vec<bool> = self
            .archived
            .iter()
            .map(|entry| {
                self.workspace
                    .upgrade()
                    .is_some_and(|w| w.read(cx).is_deleting(&entry.session.id))
            })
            .collect();
        let shown: Vec<ArchivedSession> = self
            .archived
            .iter()
            .zip(deleting)
            .filter(|(_, deleting)| !deleting)
            .map(|(entry, _)| entry.clone())
            .collect();
        let mut rows: Vec<AnyElement> = Vec::new();
        if shown.is_empty() {
            rows.push(
                div()
                    .w_full()
                    .py(px(14.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .child(div().opacity(0.4).child(icon("archive", 24., p.t300)))
                    .child(
                        div()
                            .text_style(crate::ui::text::HINT)
                            .text_color(p.t300)
                            .child("No archived sessions"),
                    )
                    .into_any_element(),
            );
        }
        let last = shown.len().saturating_sub(1);
        for (index, entry) in shown.into_iter().enumerate() {
            let restore_id = entry.session.id.clone();
            let session = entry.session.clone();
            rows.push(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(48.))
                    .pl(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_style(crate::ui::text::MENU_ITEM)
                                    .text_color(p.fg)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(
                                        entry
                                            .session
                                            .title
                                            .clone()
                                            .unwrap_or_else(|| "Untitled".into()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_style(TextStyle::new(12.).mono())
                                    .text_color(p.t300)
                                    .child(entry.session.short_id.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_style(TextStyle::new(12.))
                            .text_color(p.t300)
                            .child(relative_time(entry.archived_at, Utc::now())),
                    )
                    .child(tool_button(
                        ElementId::Name(format!("archive-restore-{index}").into()),
                        "rotate-ccw",
                        15.,
                        cx,
                        cx.listener(move |this, _, _, cx| this.restore(restore_id.clone(), cx)),
                    ))
                    .child(tool_button(
                        ElementId::Name(format!("archive-delete-{index}").into()),
                        "trash-2",
                        15.,
                        cx,
                        // Close first: the delete confirmation is a sheet of its own.
                        cx.listener(move |this, _, _, cx| {
                            let session = session.clone();
                            this.workspace
                                .update(cx, |w, cx| w.ask_to_delete(session, cx))
                                .ok();
                        }),
                    ))
                    .into_any_element(),
            );
            if index == last {
                self.load_next_page(cx);
            }
        }
        let close = cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx));
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header("Archive", close, cx))
            .child(
                div()
                    .px(px(10.))
                    .pt(px(4.))
                    .pb(px(6.))
                    .child(menu::search_field(&self.input, cx)),
            )
            .child(
                div()
                    .id("archive-rows")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .child(menu::menu(rows)),
            )
    }
}

/// A project header's menu: Color and Remove from Sidebar.
pub struct ProjectMenu {
    workspace: WeakEntity<Workspace>,
    project_id: String,
    /// The colour level (project-color-picker.tsx).
    picking_color: bool,
}

impl ProjectMenu {
    pub fn view(workspace: WeakEntity<Workspace>, project_id: String, cx: &mut App) -> AnyView {
        cx.new(|cx| {
            if let Some(entity) = workspace.upgrade() {
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            }
            Self {
                workspace,
                project_id,
                picking_color: false,
            }
        })
        .into()
    }

    fn set_color(&self, color: Option<&'static str>, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let projects = workspace.read(cx).services.projects.clone();
        let id = self.project_id.clone();
        cx.spawn(async move |_, _| {
            let _ = projects.set_badge_color(&id, color).await;
        })
        .detach();
    }

    fn color_level(&self, current: Option<String>, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let presets: Vec<AnyElement> = ProjectBadgeColor::ALL
            .into_iter()
            .map(|preset| {
                let selected = current.as_deref() == Some(preset.name());
                div()
                    .id(ElementId::Name(format!("color-{}", preset.name()).into()))
                    .size(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(32.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |ring| ring.border_2().border_color(p.t200))
                            .child(
                                div()
                                    .size(px(28.))
                                    .rounded_full()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .when(selected, |gap| gap.border_2().border_color(p.bg))
                                    .child(
                                        div().size(px(24.)).rounded_full().bg(rgb(preset.hex())),
                                    ),
                            ),
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.set_color(Some(preset.name()), cx)),
                    )
                    .into_any_element()
            })
            .collect();
        let resolved = ProjectBadgeColor::resolve(current.as_deref());
        let custom = current
            .as_deref()
            .filter(|c| c.starts_with('#'))
            .map(str::to_owned);
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(menu::back_header(
                "Back",
                "Color",
                cx.listener(|this, _, _, cx| {
                    this.picking_color = false;
                    cx.notify();
                }),
                cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx)),
                cx,
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .px(px(8.))
                    .py(px(4.))
                    .children(presets),
            )
            .child(
                div()
                    .mx(px(16.))
                    .mt(px(8.))
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(p.muted)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .text_style(TextStyle::new(13.))
                    .text_color(p.t300)
                    .child(
                        div()
                            .id("color-clear")
                            .min_h(px(44.))
                            .flex()
                            .items_center()
                            .when(current.is_none(), |b| b.opacity(0.5))
                            .when(current.is_some(), |b| {
                                b.on_click(cx.listener(|this, _, _, cx| this.set_color(None, cx)))
                            })
                            .child("Clear color"),
                    )
                    .child(div().flex_1())
                    .when_some(resolved, |row, color| {
                        row.child(div().size(px(7.)).rounded_full().bg(rgb(color)))
                    })
                    .when_some(custom, |row, hex| row.child(hex)),
            )
    }
}

impl Render for ProjectMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div();
        };
        let project = workspace.read(cx).project(&self.project_id).cloned();
        let current = project.as_ref().and_then(|p| p.badge_color.clone());
        if self.picking_color {
            return div()
                .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                .child(self.color_level(current, cx));
        }
        let title = project.map(|p| p.name).unwrap_or_default();
        let close = cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx));
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header(title, close, cx))
            .child(menu::menu([
                MenuChoice::new("project-color", "Color")
                    .icon("circle")
                    .disclosure()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.picking_color = true;
                        cx.notify();
                    }))
                    .into_any_element(),
                menu::separator(cx).into_any_element(),
                MenuChoice::new("project-remove", "Remove from Sidebar")
                    .icon("x")
                    .on_click(cx.listener(|this, _, _, cx| {
                        dismiss(&this.workspace, cx);
                        let Some(workspace) = this.workspace.upgrade() else {
                            return;
                        };
                        let projects = workspace.read(cx).services.projects.clone();
                        let id = this.project_id.clone();
                        let weak = this.workspace.clone();
                        cx.spawn(async move |_, cx| {
                            if let Err(error) = projects.remove_from_sidebar(&id).await {
                                weak.update(cx, |w, cx| {
                                    w.toast("Failed to remove project", Some(error.message), cx)
                                })
                                .ok();
                            }
                        })
                        .detach();
                    }))
                    .into_any_element(),
            ]))
    }
}

/// A session row's menu (session-row.tsx): Pin, Continue in…, Archive, Delete.
pub struct SessionRowMenu {
    workspace: WeakEntity<Workspace>,
    session_id: String,
    /// The "Continue in…" level of a project session.
    continuing: bool,
}

impl SessionRowMenu {
    pub fn view(workspace: WeakEntity<Workspace>, session_id: String, cx: &mut App) -> AnyView {
        cx.new(|cx| {
            if let Some(entity) = workspace.upgrade() {
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            }
            Self {
                workspace,
                session_id,
                continuing: false,
            }
        })
        .into()
    }

    fn continue_session(
        &self,
        checkout: ContinuationCheckout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        dismiss(&self.workspace, cx);
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let workspace_ref = workspace.read(cx);
        let scratch = workspace_ref
            .session(&self.session_id)
            .is_some_and(|s| workspace_ref.is_scratch(&s.project_id));
        let sessions = workspace_ref.services.sessions.clone();
        let id = self.session_id.clone();
        let weak = self.workspace.clone();
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let result = sessions
                .continue_session(&id, checkout, scratch, Utc::now())
                .await;
            let _ = handle.update(cx, |_, window, cx| {
                weak.update(cx, |w, cx| match result {
                    Ok(fork) => w.open_session(&fork.id, window, cx),
                    Err(error) => w.toast(error.message, None, cx),
                })
                .ok();
            });
        })
        .detach();
    }
}

impl Render for SessionRowMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div();
        };
        let workspace = workspace.read(cx);
        let Some(session): Option<SessionSummary> = workspace.session(&self.session_id) else {
            return div();
        };
        let pinned = workspace.is_pinned(&session.id);
        let scratch = workspace.is_scratch(&session.project_id);
        let title = session.display_title().to_owned();
        if self.continuing {
            return div()
                .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                .flex()
                .flex_col()
                .child(menu::back_header(
                    "Back",
                    "Continue in…",
                    cx.listener(|this, _, _, cx| {
                        this.continuing = false;
                        cx.notify();
                    }),
                    cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx)),
                    cx,
                ))
                .child(menu::menu([
                    MenuChoice::new("continue-session", "Continue in new session")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.continue_session(ContinuationCheckout::SameCheckout, window, cx)
                        }))
                        .into_any_element(),
                    MenuChoice::new("continue-worktree", "Continue in new worktree")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.continue_session(ContinuationCheckout::NewWorktree, window, cx)
                        }))
                        .into_any_element(),
                ]));
        }
        let archive = session.clone();
        let delete = session.clone();
        let close = cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx));
        let continue_row = if scratch {
            MenuChoice::new("continue-session", "Continue in new session")
                .icon("git-branch")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.continue_session(ContinuationCheckout::SameCheckout, window, cx)
                }))
        } else {
            MenuChoice::new("continue-in", "Continue in…")
                .icon("git-branch")
                .disclosure()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.continuing = true;
                    cx.notify();
                }))
        };
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header(title, close, cx))
            .child(menu::menu([
                MenuChoice::new("row-pin", if pinned { "Unpin" } else { "Pin" })
                    .icon(if pinned { "pin-off" } else { "pin" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        dismiss(&this.workspace, cx);
                        let id = this.session_id.clone();
                        this.workspace
                            .update(cx, |w, cx| w.toggle_pin(&id, cx))
                            .ok();
                    }))
                    .into_any_element(),
                MenuChoice::new("row-icon", "Change icon")
                    .icon("sparkles")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let Some(workspace) = this.workspace.upgrade() else {
                            return;
                        };
                        let sheets = workspace.read(cx).shell.sheets.clone();
                        let view = SessionIconSheet::view(
                            this.workspace.clone(),
                            this.session_id.clone(),
                            cx,
                        );
                        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
                    }))
                    .into_any_element(),
                continue_row.into_any_element(),
                menu::separator(cx).into_any_element(),
                MenuChoice::new("row-archive", "Archive")
                    .icon("archive")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        dismiss(&this.workspace, cx);
                        let session = archive.clone();
                        this.workspace
                            .update(cx, |w, cx| w.archive(session, cx))
                            .ok();
                    }))
                    .into_any_element(),
                MenuChoice::new("row-delete", removal_text::DELETE)
                    .icon("trash-2")
                    .destructive()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let session = delete.clone();
                        this.workspace
                            .update(cx, |w, cx| w.ask_to_delete(session, cx))
                            .ok();
                    }))
                    .into_any_element(),
            ]))
    }
}

/// 48-icon session icon picker sheet (`SESSION_ICONS`), synced via `PATCH /v1/sessions/:id`.
pub struct SessionIconSheet {
    workspace: WeakEntity<Workspace>,
    session_id: String,
}

impl SessionIconSheet {
    pub fn view(workspace: WeakEntity<Workspace>, session_id: String, cx: &mut App) -> AnyView {
        cx.new(|cx| {
            if let Some(entity) = workspace.upgrade() {
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            }
            Self {
                workspace,
                session_id,
            }
        })
        .into()
    }
}

impl Render for SessionIconSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let current = self
            .workspace
            .upgrade()
            .and_then(|w| w.read(cx).session(&self.session_id))
            .map(|s| session_icon(s.icon.as_deref()).to_owned())
            .unwrap_or_else(|| "chat".to_owned());
        let close = cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx));
        let rows = SESSION_ICONS.chunks(6).enumerate().map(|(row_ix, chunk)| {
            div()
                .id(ElementId::Name(format!("icon-row-{row_ix}").into()))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.))
                .children(chunk.iter().copied().map(|name| {
                    let selected = current == name;
                    div()
                        .id(ElementId::Name(format!("session-icon-{name}").into()))
                        .size(px(44.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(8.))
                        .when(selected, |cell| {
                            cell.bg(p.primary.opacity(0.14))
                                .border_1()
                                .border_color(p.primary.opacity(0.45))
                        })
                        .active(|s| s.bg(p.pressed))
                        .child(glyphs::session_icon(
                            name,
                            20.,
                            if selected { p.primary } else { p.t200 },
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let id = this.session_id.clone();
                            this.workspace
                                .update(cx, |w, cx| w.set_session_icon(&id, name, cx))
                                .ok();
                            dismiss(&this.workspace, cx);
                        }))
                }))
        });
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header("Change icon", close, cx))
            .child(
                div()
                    .id("session-icon-grid")
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .px(px(14.))
                    .pt(px(6.))
                    .pb(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(rows),
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CustomizeLevel {
    Root,
    Grouping,
    Ordering,
    Show,
    StatusFilter,
    PrFilter,
}

/// The left panel's Customize menu (`crates/shell/src/shell/sidebar_customize.rs`):
/// grouping, chat & project ordering, row details, status/PR filters, and quick actions.
pub struct CustomizeSheet {
    workspace: WeakEntity<Workspace>,
    level: CustomizeLevel,
}

impl CustomizeSheet {
    pub fn view(workspace: WeakEntity<Workspace>, cx: &mut App) -> AnyView {
        cx.new(|cx| {
            if let Some(entity) = workspace.upgrade() {
                cx.observe(&entity, |_, _, cx| cx.notify()).detach();
            }
            Self {
                workspace,
                level: CustomizeLevel::Root,
            }
        })
        .into()
    }
}

impl Render for CustomizeSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace_entity) = self.workspace.upgrade() else {
            return div();
        };
        let prefs = workspace_entity.read(cx).preferences().clone();
        let close = cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx));
        let back = cx.listener(|this, _, _, cx| {
            this.level = CustomizeLevel::Root;
            cx.notify();
        });

        match self.level {
            CustomizeLevel::Grouping => {
                let rows: Vec<AnyElement> = SessionGroupMode::ALL
                    .into_iter()
                    .map(|mode| {
                        MenuChoice::new(
                            ElementId::Name(format!("group-{}", mode.as_str()).into()),
                            mode.label(),
                        )
                        .checked(prefs.group_mode == mode)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workspace
                                .update(cx, |w, cx| w.set_group_mode(mode, cx))
                                .ok();
                        }))
                        .into_any_element()
                    })
                    .collect();
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(menu::back_header("Back", "Grouping", back, close, cx))
                    .child(menu::menu(rows))
            }
            CustomizeLevel::Ordering => {
                let p = cx.palette().clone();
                let mut rows: Vec<AnyElement> = Vec::new();
                rows.push(
                    div()
                        .px(px(10.))
                        .pt(px(6.))
                        .pb(px(2.))
                        .text_style(TextStyle::new(12.).weight(600.))
                        .text_color(p.t300)
                        .child("Chats")
                        .into_any_element(),
                );
                for order in ChatOrder::ALL {
                    rows.push(
                        MenuChoice::new(
                            ElementId::Name(format!("chat-order-{}", order.as_str()).into()),
                            order.label(),
                        )
                        .checked(prefs.chat_order == order)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workspace
                                .update(cx, |w, cx| w.set_chat_order(order, cx))
                                .ok();
                        }))
                        .into_any_element(),
                    );
                }
                rows.push(menu::separator(cx).into_any_element());
                rows.push(
                    div()
                        .px(px(10.))
                        .pt(px(6.))
                        .pb(px(2.))
                        .text_style(TextStyle::new(12.).weight(600.))
                        .text_color(p.t300)
                        .child("Projects & tie-breaker")
                        .into_any_element(),
                );
                for mode in SessionSortMode::ALL {
                    rows.push(
                        MenuChoice::new(
                            ElementId::Name(format!("sort-{}", mode.as_str()).into()),
                            mode.label(),
                        )
                        .checked(prefs.sort_mode == mode)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workspace
                                .update(cx, |w, cx| w.set_sort_mode(mode, cx))
                                .ok();
                        }))
                        .into_any_element(),
                    );
                }
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(menu::back_header("Back", "Ordering", back, close, cx))
                    .child(menu::menu(rows))
            }
            CustomizeLevel::Show => {
                let mut rows: Vec<AnyElement> = [
                    ShowOption::UpdatedTime,
                    ShowOption::PullRequest,
                    ShowOption::Branch,
                    ShowOption::Summary,
                ]
                .into_iter()
                .map(|option| {
                    MenuChoice::new(
                        ElementId::Name(format!("show-{}", option.storage_key()).into()),
                        option.label(),
                    )
                    .checked(prefs.show.get(option))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.workspace
                            .update(cx, |w, cx| w.toggle_show_option(option, cx))
                            .ok();
                    }))
                    .into_any_element()
                })
                .collect();
                rows.push(menu::separator(cx).into_any_element());
                rows.push(
                    MenuChoice::new("show-session-icons", "Session icons")
                        .checked(prefs.session_icons)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace
                                .update(cx, |w, cx| w.toggle_session_icons(cx))
                                .ok();
                        }))
                        .into_any_element(),
                );
                rows.push(
                    MenuChoice::new("show-nest-delegations", "Nest delegations")
                        .checked(prefs.nest_delegations)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace
                                .update(cx, |w, cx| w.toggle_nest_delegations(cx))
                                .ok();
                        }))
                        .into_any_element(),
                );
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(menu::back_header("Back", "Show", back, close, cx))
                    .child(menu::menu(rows))
            }
            CustomizeLevel::StatusFilter => {
                let rows: Vec<AnyElement> = StatusFilter::ALL
                    .into_iter()
                    .map(|filter| {
                        MenuChoice::new(
                            ElementId::Name(format!("filter-status-{}", filter.as_str()).into()),
                            filter.label(),
                        )
                        .checked(prefs.filters.status.contains(&filter))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workspace
                                .update(cx, |w, cx| w.toggle_status_filter(filter, cx))
                                .ok();
                        }))
                        .into_any_element()
                    })
                    .collect();
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(menu::back_header("Back", "Status filter", back, close, cx))
                    .child(menu::menu(rows))
            }
            CustomizeLevel::PrFilter => {
                let rows: Vec<AnyElement> = PullRequestFilter::ALL
                    .into_iter()
                    .map(|filter| {
                        MenuChoice::new(
                            ElementId::Name(format!("filter-pr-{}", filter.as_str()).into()),
                            filter.label(),
                        )
                        .checked(prefs.filters.pull_request.contains(&filter))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.workspace
                                .update(cx, |w, cx| w.toggle_pr_filter(filter, cx))
                                .ok();
                        }))
                        .into_any_element()
                    })
                    .collect();
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(menu::back_header(
                        "Back",
                        "Pull request filter",
                        back,
                        close,
                        cx,
                    ))
                    .child(menu::menu(rows))
            }
            CustomizeLevel::Root => {
                let status_count = prefs.filters.status.len();
                let pr_count = prefs.filters.pull_request.len();
                let mut rows: Vec<AnyElement> = vec![
                    MenuChoice::new("customize-grouping", "Grouping")
                        .icon("folder")
                        .value(prefs.group_mode.label())
                        .disclosure()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.level = CustomizeLevel::Grouping;
                            cx.notify();
                        }))
                        .into_any_element(),
                    MenuChoice::new("customize-ordering", "Ordering")
                        .icon("arrow-down-up")
                        .value(prefs.chat_order.label())
                        .disclosure()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.level = CustomizeLevel::Ordering;
                            cx.notify();
                        }))
                        .into_any_element(),
                    MenuChoice::new("customize-show", "Show")
                        .icon("eye")
                        .disclosure()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.level = CustomizeLevel::Show;
                            cx.notify();
                        }))
                        .into_any_element(),
                    menu::separator(cx).into_any_element(),
                    MenuChoice::new("customize-filter-status", "Filter by status")
                        .icon("list-filter")
                        .value(if status_count > 0 {
                            status_count.to_string()
                        } else {
                            String::new()
                        })
                        .disclosure()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.level = CustomizeLevel::StatusFilter;
                            cx.notify();
                        }))
                        .into_any_element(),
                    MenuChoice::new("customize-filter-pr", "Filter by pull request")
                        .icon("git-pull-request")
                        .value(if pr_count > 0 {
                            pr_count.to_string()
                        } else {
                            String::new()
                        })
                        .disclosure()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.level = CustomizeLevel::PrFilter;
                            cx.notify();
                        }))
                        .into_any_element(),
                ];
                if prefs.filters.is_active() {
                    rows.push(
                        MenuChoice::new("customize-reset-filters", "Reset filters")
                            .icon("rotate-ccw")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.workspace.update(cx, |w, cx| w.reset_filters(cx)).ok();
                            }))
                            .into_any_element(),
                    );
                }
                rows.push(menu::separator(cx).into_any_element());
                rows.push(
                    MenuChoice::new("customize-mark-all-read", "Mark all as read")
                        .icon("check")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace.update(cx, |w, cx| w.mark_all_read(cx)).ok();
                            dismiss(&this.workspace, cx);
                        }))
                        .into_any_element(),
                );
                rows.push(
                    MenuChoice::new("customize-collapse-all", "Collapse / expand groups")
                        .icon("chevrons-down-up")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace
                                .update(cx, |w, cx| w.toggle_all_projects(cx))
                                .ok();
                            dismiss(&this.workspace, cx);
                        }))
                        .into_any_element(),
                );
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(sheet_header("Customize", close, cx))
                    .child(menu::menu(rows))
            }
        }
    }
}
