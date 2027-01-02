//! Search across live sessions, open projects and files in one checkout.
use super::search::{self, action, highlighted, line, marked, Attention, Hit, Row, Scope};
use super::sheets::{
    filter_field, filter_matches, filter_needle, list_max_height, project_filter_input,
    project_matches, ArchiveSheet, PROJECT_FILTER_FROM,
};
use super::store::{self, Workspace};
use crate::services::files::{file_name, parent, search_input, FileSearchResults, FileSearchSort};
use crate::services::projects::ProjectSummary;
use crate::services::sessions::{search_pattern, SessionSummary};
use crate::shell::tabs::covered_bottom_for_window;
use crate::shell::{FileLocation, PanelRoute, Route};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::menu::{self, MenuChoice, NATURAL_LINE_HEIGHT};
use crate::ui::search_field::bare_input;
use crate::ui::segmented::{segmented, Segment};
use crate::ui::text_input::TextInput;
use crate::ui::{icon, sheet_header, sheet_menu, tab_header};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, Context, Entity, ScrollHandle, Task, WeakEntity,
    Window,
};
use regex::Regex;
use std::collections::HashSet;
use std::time::Duration;

// The workspace root still imports this factory by its original name.
pub use SearchScreen as SearchPalette;
const HISTORY: &str = "chro.mobile-search-history.v1";

pub struct SearchScreen {
    workspace: WeakEntity<Workspace>,
    input: Entity<TextInput>,
    query: String,
    pattern: Option<Regex>,
    scope: Scope,
    project: Option<String>,
    history: Vec<String>,
    found: Vec<SessionSummary>,
    search: Option<Task<()>>,
    session_error: bool,
    file_project: Option<String>,
    files: FileSearchResults,
    file_search: Option<Task<()>>,
    file_error: bool,
    expanded: HashSet<String>,
    scroll: ScrollHandle,
}

// Allow a multi-line explanation to wrap within the phone's margins.
fn hint(text: impl Into<gpui::SharedString>, cx: &App) -> gpui::Div {
    div()
        .w_full()
        .px(px(16.))
        .py(px(12.))
        .text_center()
        .text_style(crate::ui::text::HINT)
        .text_color(cx.palette().t300)
        .child(
            div()
                .w_full()
                .line_clamp(3)
                .overflow_hidden()
                .child(text.into()),
        )
}

fn projects(w: &Workspace) -> impl Iterator<Item = &ProjectSummary> {
    w.projects()
        .open_projects
        .iter()
        .filter(|p| !w.is_scratch(&p.id))
}

fn default_project(w: &Workspace) -> Option<&ProjectSummary> {
    w.projects()
        .recents
        .iter()
        .find_map(|recent| projects(w).find(|p| p.id == recent.id))
        .or_else(|| projects(w).next())
}

impl SearchScreen {
    pub fn view(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut App) -> AnyView {
        let input = bare_input("Search sessions and files", cx);
        cx.new(|cx: &mut Context<Self>| {
            let screen = cx.weak_entity();
            input.update(cx, |i, _| {
                i.set_on_submit(move |query, window, cx| {
                    window.blur(cx);
                    screen
                        .update(cx, |this, cx| {
                            this.remember(query, cx);
                            cx.notify();
                        })
                        .ok();
                })
            });
            let focus = input.read(cx).focus_handle();
            cx.on_focus(&focus, window, |_, _, cx| cx.notify()).detach();
            cx.on_blur(&focus, window, |_, _, cx| cx.notify()).detach();
            cx.observe(&input, |this, input, cx| {
                let query = input.read(cx).content().trim().to_owned();
                if this.query != query {
                    this.query = query;
                    this.pattern = search_pattern(&this.query);
                    this.refresh(cx);
                }
                cx.notify();
            })
            .detach();
            let mut history = Vec::new();
            if let Some(w) = workspace.upgrade() {
                history = w
                    .read(cx)
                    .system
                    .as_ref()
                    .and_then(|s| s.defaults.string(HISTORY))
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
                cx.observe(&w, |this, w, cx| {
                    this.sync_workspace(&w, cx);
                    cx.notify();
                })
                .detach();
            }
            let mut view = Self {
                workspace,
                input,
                query: String::new(),
                pattern: None,
                scope: Scope::All,
                project: None,
                history,
                found: Vec::new(),
                search: None,
                session_error: false,
                file_project: None,
                files: Default::default(),
                file_search: None,
                file_error: false,
                expanded: HashSet::new(),
                scroll: ScrollHandle::new(),
            };
            if let Some(w) = view.workspace.upgrade() {
                view.sync_workspace(&w, cx);
            }
            view
        })
        .into()
    }

    fn sync_workspace(&mut self, w: &Entity<Workspace>, cx: &mut Context<Self>) {
        if let Some(query) = w.update(cx, |w, _| w.pending_search.take()) {
            self.scope = Scope::All;
            self.project = None;
            self.input
                .update(cx, |i, cx| i.set_content(query.clone(), cx));
            self.pattern = search_pattern(&query);
            self.query = query;
            self.refresh(cx);
            return;
        }
        let w = w.read(cx);
        if self
            .project
            .as_ref()
            .is_some_and(|id| !projects(w).any(|p| p.id == *id))
        {
            self.project = None;
        }
        if self.file_project != self.file_target(w) {
            self.refresh(cx);
        }
    }

    /// The project whose files are searched. Files keeps the project picked
    /// in it; All searches the files of the project its sessions are
    /// filtered to. Either falls back to the most recent open project.
    fn file_target(&self, w: &Workspace) -> Option<String> {
        let open = |id: &String| projects(w).any(|p| p.id == *id);
        let chosen = match self.scope {
            Scope::Files => self
                .file_project
                .clone()
                .filter(open)
                .or_else(|| self.project.clone()),
            Scope::All => self.project.clone(),
            Scope::Sessions | Scope::Needs => return None,
        };
        chosen.or_else(|| default_project(w).map(|p| p.id.clone()))
    }

    /// The project picker's choice: the searched files' project in Files,
    /// the sessions' project filter everywhere else.
    fn pick_project(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.scope == Scope::Files {
            self.file_project = id;
        } else {
            self.project = id;
        }
        self.refresh(cx);
        cx.notify();
    }

    fn save(&self, cx: &App) {
        if let Some(w) = self.workspace.upgrade() {
            if let Some(system) = &w.read(cx).system {
                let value = (!self.history.is_empty())
                    .then(|| serde_json::to_string(&self.history).ok())
                    .flatten();
                system.defaults.set_string(HISTORY, value.as_deref());
            }
        }
    }

    fn remember(&mut self, query: &str, cx: &App) {
        self.history = search_input::push_history(query, &self.history);
        self.save(cx);
    }

    fn commit(&mut self, window: &mut Window, cx: &mut App) {
        window.blur(cx);
        self.history = search_input::push_history(&self.query, &self.history);
        self.save(cx);
    }

    fn select(&mut self, scope: Scope, window: &mut Window, cx: &mut Context<Self>) {
        window.blur(cx);
        self.scope = scope;
        self.refresh(cx);
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(w) = self.workspace.upgrade() else {
            return;
        };
        let w = w.read(cx);
        self.scroll.set_offset(Default::default());
        // Dropping each GPUI task cancels its old debounce or pending reply.
        self.search = None;
        self.file_search = None;
        self.found.clear();
        self.files = Default::default();
        self.expanded.clear();
        self.session_error = false;
        self.file_error = false;
        self.file_project = self.file_target(w);
        if self.query.is_empty() {
            return;
        }
        let delay = Duration::from_millis(150);
        if self.scope != Scope::Files {
            let sessions = w.services.sessions.clone();
            let query = self.query.clone();
            self.search = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let found = sessions.search(&query).await;
                this.update(cx, |this, cx| {
                    this.search = None;
                    this.session_error = found.is_err();
                    this.found = found.unwrap_or_default();
                    cx.notify();
                })
                .ok();
            }));
        }
        if let Some(id) = self.file_project.clone() {
            let files = w.services.files.clone();
            let query = self.query.clone();
            self.file_search = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let results = files
                    .search_content(
                        &id,
                        &query,
                        false,
                        FileSearchSort::Relevance,
                        search_input::RESULT_LIMIT,
                    )
                    .await;
                this.update(cx, |this, cx| {
                    this.file_search = None;
                    this.file_error = results.is_err();
                    this.files = results.unwrap_or_default();
                    cx.notify();
                })
                .ok();
            }));
        }
    }

    fn choose_project(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.blur(cx);
        let Some(w) = self.workspace.upgrade() else {
            return;
        };
        let sheets = w.read(cx).shell.sheets.clone();
        let input = project_filter_input(cx);
        let view = ProjectPicker {
            screen: cx.weak_entity(),
            workspace: self.workspace.clone(),
            input: input.clone(),
        };
        let view = cx
            .new(|cx| {
                cx.observe(&input, |_, _, cx| cx.notify()).detach();
                view
            })
            .into();
        sheets.update(cx, |s, cx| s.present(view, false, cx));
    }

    fn filters(&self, w: &Workspace, count: String, cx: &Context<Self>) -> impl IntoElement {
        let p = cx.palette();
        let screen = cx.weak_entity();
        let selected = if self.scope == Scope::Files {
            &self.file_project
        } else {
            &self.project
        };
        let name = selected.as_deref().and_then(|id| w.project_name(id));
        let tint = if name.is_some() { p.primary } else { p.t200 };
        let mut outline = p.primary;
        outline.a = 0.45;
        let segments = segmented(
            "search-scope",
            self.scope,
            vec![
                Segment::new(Scope::All, "All"),
                Segment::new(Scope::Sessions, "Sessions"),
                Segment::new(Scope::Needs, "Needs you"),
                Segment::new(Scope::Files, "Files"),
            ],
            move |scope, window, cx| {
                screen
                    .update(cx, |this, cx| this.select(scope, window, cx))
                    .ok();
            },
            cx,
        );
        div()
            .flex_none()
            .px(px(12.))
            .pb(px(6.))
            .child(segments)
            .child(
                div()
                    .mt(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("search-project")
                            .h(px(30.))
                            .min_w_0()
                            .px(px(10.))
                            .flex()
                            .gap(px(6.))
                            .items_center()
                            .rounded(px(15.))
                            .border_1()
                            .border_color(if name.is_some() { outline } else { p.border })
                            .text_style(TextStyle::new(13.).weight(500.))
                            .text_color(tint)
                            .child(icon("folder", 14., tint))
                            .child(line().child(name.unwrap_or_else(|| "All projects".to_string())))
                            .child(icon("chevron-down", 13., tint))
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_project(window, cx)),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_style(TextStyle::new(12.5))
                            .text_color(p.t300)
                            .child(count),
                    ),
            )
    }

    fn history_rows(&self, rows: &mut Vec<AnyElement>, cx: &Context<Self>) {
        if self.history.is_empty() {
            return;
        }
        let p = cx.palette();
        rows.push(
            div()
                .flex()
                .items_center()
                .child(menu::label("Recent searches", cx))
                .child(div().flex_1())
                .child(
                    div()
                        .id("history-clear")
                        .px(px(10.))
                        .py(px(8.))
                        .text_style(TextStyle::new(12.5).weight(500.))
                        .text_color(p.primary)
                        .child("Clear")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.history.clear();
                            this.save(cx);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        );
        for (index, term) in self.history.iter().take(5).enumerate() {
            let term = term.clone();
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id(("recent", index))
                            .flex_1()
                            .min_w_0()
                            .h(px(44.))
                            .pl(px(10.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .text_style(TextStyle::new(15.))
                            .text_color(p.t200)
                            .active(|s| s.bg(p.pressed))
                            .child(icon("clock", 16., p.t400))
                            .child(line().child(term.clone()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.blur(cx);
                                this.input
                                    .update(cx, |i, cx| i.set_content(term.clone(), cx));
                                this.remember(&term, cx);
                            })),
                    )
                    .child(
                        div()
                            .id(("forget", index))
                            .size(px(40.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("x", 16., p.t400))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.history.remove(index);
                                this.save(cx);
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
    }

    fn result(&self, hit: &Hit, kind: Row, w: &Workspace, cx: &Context<Self>) -> AnyElement {
        let id = hit.session.id.clone();
        search::session_row(hit, kind, self.pattern.as_ref(), w, cx)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.commit(window, cx);
                this.workspace
                    .update(cx, |w, cx| w.open_session(&id, window, cx))
                    .ok();
            }))
            .into_any_element()
    }

    fn idle(&self, hits: &[Hit], w: &Workspace, cx: &Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        if self.scope.files() {
            self.history_rows(&mut rows, cx);
        }
        if self.scope == Scope::Files {
            let prompt = self
                .file_project
                .as_deref()
                .and_then(|id| w.project_name(id))
                .map(|name| format!("Search file names and contents in {name}"))
                .unwrap_or_else(|| "Open a project to search files".into());
            rows.push(hint(prompt, cx).into_any_element());
            return rows;
        }
        if self.scope != Scope::Sessions {
            let mut last = None;
            for hit in hits.iter().filter(|h| h.attention != Attention::None) {
                let label = match (self.scope, hit.attention) {
                    (Scope::All, _) => "Needs you",
                    (_, Attention::Waiting) => "Waiting for you",
                    _ => "Failed",
                };
                if last != Some(label) {
                    rows.push(menu::label(label, cx).into_any_element());
                    last = Some(label);
                }
                rows.push(self.result(hit, Row::State, w, cx));
            }
            if self.scope == Scope::Needs && hits.is_empty() {
                rows.push(hint("Nothing needs you right now", cx).into_any_element());
            }
        }
        if self.scope != Scope::Needs {
            let opened = search::recent(hits, self.scope);
            if !opened.is_empty() {
                rows.push(menu::label("Recently opened", cx).into_any_element());
                rows.extend(
                    opened
                        .into_iter()
                        .map(|h| self.result(h, Row::Recent, w, cx)),
                );
            }
            if rows.is_empty() {
                rows.push(hint("No recently opened sessions", cx).into_any_element());
            }
        }
        rows
    }

    fn file_rows(&self, rows: &mut Vec<AnyElement>, cx: &Context<Self>) {
        let Some(project) = &self.file_project else {
            return;
        };
        let p = cx.palette();
        let limit = if self.scope == Scope::All {
            2
        } else {
            search_input::RESULT_LIMIT
        };
        let needles = search_input::plain_needles(&self.query);
        for (index, hit) in self
            .files
            .hits
            .iter()
            .filter(|h| h.is_file)
            .take(limit)
            .enumerate()
        {
            if index > 0 {
                rows.push(menu::separator(cx).into_any_element());
            }
            let open = |line| {
                let location = FileLocation {
                    project_id: project.clone(),
                    session_id: None,
                    path: hit.path.clone(),
                    line,
                };
                cx.listener(move |this, _, window, cx| {
                    this.commit(window, cx);
                    store::push(
                        &this.workspace,
                        Route::Panel(PanelRoute::File(location.clone())),
                        window,
                        cx,
                    );
                })
            };
            let name = file_name(&hit.path);
            let ranges = search_input::needle_ranges(name, &needles);
            rows.push(
                div()
                    .id(("file", index))
                    .flex()
                    .items_center()
                    .px(px(10.))
                    .gap(px(8.))
                    .min_h(px(44.))
                    .active(|s| s.bg(p.pressed))
                    .child(icon("file", 16., p.t300))
                    .child(
                        line()
                            .max_w(gpui::relative(0.7))
                            .text_style(TextStyle::new(15.).weight(500.))
                            .text_color(p.fg)
                            .child(highlighted(name, ranges, p)),
                    )
                    .child(
                        line()
                            .flex_1()
                            .text_style(TextStyle::new(12.5))
                            .text_color(p.t300)
                            .child(parent(&hit.path).to_owned()),
                    )
                    .on_click(open(None))
                    .into_any_element(),
            );
            let expanded = self.expanded.contains(&hit.path);
            for (i, m) in hit
                .lines
                .iter()
                .take(if expanded { usize::MAX } else { 2 })
                .enumerate()
            {
                let (text, ranges) = file_snippet(m);
                rows.push(
                    div()
                        .id(gpui::SharedString::from(format!("match-{index}-{i}")))
                        .flex()
                        .items_center()
                        .pl(px(26.))
                        .pr(px(10.))
                        .gap(px(8.))
                        .min_h(px(36.))
                        .active(|s| s.bg(p.pressed))
                        .child(
                            div()
                                .w(px(30.))
                                .flex_none()
                                .text_right()
                                .text_style(TextStyle::new(12.).mono())
                                .text_color(p.t400)
                                .child(m.line_number.to_string()),
                        )
                        .child(
                            line()
                                .flex_1()
                                .text_style(TextStyle::new(12.5).mono())
                                .text_color(p.t200)
                                .child(highlighted(&text, ranges, p)),
                        )
                        .on_click(open(u32::try_from(m.line_number).ok()))
                        .into_any_element(),
                );
            }
            if hit.lines.len() > 2 {
                let path = hit.path.clone();
                let label = if expanded {
                    "Show fewer".into()
                } else {
                    format!("+{} more in this file", hit.lines.len() - 2)
                };
                rows.push(
                    div()
                        .id(("expand-file", index))
                        .pl(px(64.))
                        .flex()
                        .items_center()
                        .h(px(36.))
                        .text_style(TextStyle::new(12.5).weight(500.))
                        .text_color(p.primary)
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.expanded.remove(&path) {
                                this.expanded.insert(path.clone());
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                );
            }
        }
    }

    fn active(
        &self,
        hits: &[Hit],
        projects: &[&ProjectSummary],
        w: &Workspace,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        let all = self.scope == Scope::All;
        if !hits.is_empty() {
            if all {
                rows.push(menu::label("Sessions", cx).into_any_element());
            }
            let limit = if all { 5 } else { hits.len() };
            rows.extend(
                hits.iter()
                    .take(limit)
                    .map(|h| self.result(h, Row::Result, w, cx)),
            );
            if hits.len() > limit {
                rows.push(
                    action(
                        "more-sessions",
                        "chevron-right",
                        format!("Show all {} sessions", hits.len()),
                        cx,
                    )
                    .on_click(
                        cx.listener(|this, _, window, cx| this.select(Scope::Sessions, window, cx)),
                    )
                    .into_any_element(),
                );
            }
        }
        if self.session_error {
            rows.push(
                hint("Couldn’t search the desktop. Showing local sessions.", cx).into_any_element(),
            );
        }
        if !projects.is_empty() {
            rows.push(menu::label("Projects", cx).into_any_element());
            for (i, project) in projects.iter().enumerate() {
                let id = project.id.clone();
                rows.push(
                    menu::MenuRow::new(("project-hit", i))
                        .child(icon("folder", 16., cx.palette().t300))
                        .child(line().child(marked(
                            &project.name,
                            self.pattern.as_ref(),
                            cx.palette(),
                        )))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.commit(window, cx);
                            store::push(
                                &this.workspace,
                                Route::Home {
                                    project_id: id.clone(),
                                },
                                window,
                                cx,
                            );
                        }))
                        .into_any_element(),
                );
            }
        }
        if !self.files.hits.is_empty() {
            if all {
                let name = self
                    .file_project
                    .as_deref()
                    .and_then(|id| w.project_name(id))
                    .unwrap_or_default();
                rows.push(menu::label(format!("Files in {name}"), cx).into_any_element());
            }
            self.file_rows(&mut rows, cx);
        }
        if self.file_error {
            rows.push(hint("Couldn’t search files in this project", cx).into_any_element());
        } else if self.scope == Scope::Files && self.file_project.is_none() {
            rows.push(hint("Open a project to search files", cx).into_any_element());
        }
        if self.search.is_some() || self.file_search.is_some() {
            rows.push(hint("Searching…", cx).into_any_element());
        }
        let empty = rows.is_empty();
        if empty {
            rows.push(hint(format!("No results for “{}”", self.query), cx).into_any_element());
            if self.scope == Scope::Sessions || all {
                rows.push(
                    hint(
                        "Titles, summaries, notes, branches and project names were searched.",
                        cx,
                    )
                    .into_any_element(),
                );
            }
        }
        if all || (empty && self.scope != Scope::Files) {
            rows.push(
                action(
                    "in-files",
                    "search",
                    format!("Search “{}” in files", self.query),
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| this.select(Scope::Files, window, cx)))
                .into_any_element(),
            );
        }
        if empty {
            rows.push(
                action(
                    "in-archive",
                    "archive",
                    "Search archived sessions".into(),
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.commit(window, cx);
                    let Some(w) = this.workspace.upgrade() else {
                        return;
                    };
                    let sheets = w.read(cx).shell.sheets.clone();
                    let view = ArchiveSheet::search(
                        this.workspace.clone(),
                        this.project.clone(),
                        this.query.clone(),
                        cx,
                    );
                    sheets.update(cx, |s, cx| s.present(view, false, cx));
                }))
                .into_any_element(),
            );
        }
        rows
    }
}

fn file_snippet(
    m: &crate::services::files::FileLineMatch,
) -> (String, Vec<std::ops::Range<usize>>) {
    let ranges = search_input::merge(m.ranges.clone());
    let first = ranges.first().map_or(0, |r| r.start);
    // Keep the whole beginning of short lines. For long lines, keep the
    // first match on screen even when it follows a long run of indentation.
    let offset = if m.text.len() <= 40 && m.text.is_ascii() {
        0
    } else {
        m.text[..first]
            .char_indices()
            .rev()
            .nth(16)
            .map_or(0, |(i, c)| i + c.len_utf8())
    };
    let prefix = if offset > 0 { "…" } else { "" };
    let tail = &m.text[offset..];
    let end = tail
        .char_indices()
        .nth(128)
        .map_or(tail.len(), |(at, _)| at);
    let text = format!("{prefix}{}", &tail[..end]);
    let ranges = ranges
        .iter()
        .take_while(|r| r.start < offset + end)
        .map(|r| r.start - offset + prefix.len()..(r.end - offset).min(end) + prefix.len())
        .collect();
    (text, ranges)
}

#[test]
fn file_ranges_follow_the_visible_snippet() {
    use crate::services::files::FileLineMatch;
    let line = FileLineMatch {
        text: format!("{}auth + auth", "日".repeat(30)),
        line_number: 4,
        ranges: vec![97..101, 90..94],
    };
    let (snippet, ranges) = file_snippet(&line);
    assert!(snippet.starts_with('…'));
    assert_eq!(ranges.len(), 2);
    for range in ranges {
        assert_eq!(&snippet[range], "auth");
    }
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

impl Render for SearchScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div();
        };
        let w = workspace.read(cx);
        let needle = self.pattern.as_ref();
        let hits = search::ranked(
            w.held()
                .chain(self.found.iter().filter(|s| !w.is_deleting(&s.id))),
            |id| w.search_project(id),
            &w.preferences().viewed_at,
            needle,
            self.scope,
            self.project.as_deref(),
        );
        let matches: Vec<_> = projects(w)
            .filter(|p| {
                self.scope == Scope::All
                    && self.project.as_ref().is_none_or(|id| id == &p.id)
                    && needle.is_some_and(|re| re.is_match(&p.name))
            })
            .collect();
        let idle = self.query.is_empty();
        let total = hits.len() + matches.len() + self.files.total_files;
        let label = match self.scope {
            Scope::Needs => count(hits.len(), "session"),
            _ if idle || total == 0 => String::new(),
            Scope::Sessions => count(hits.len(), "session"),
            Scope::All => count(total, "result"),
            Scope::Files => {
                let n = self.files.total_line_matches;
                format!(
                    "{} · {n}{} {}",
                    count(self.files.total_files, "file"),
                    if self.files.truncated { "+" } else { "" },
                    if n == 1 { "match" } else { "matches" }
                )
            }
        };
        let rows = if idle {
            self.idle(&hits, w, cx)
        } else {
            self.active(&hits, &matches, w, cx)
        };
        let focus = self.input.read(cx).focus_handle();
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .size_full()
            .flex()
            .flex_col()
            .bg(cx.palette().bg)
            .child(tab_header("Search", None, cx))
            .child(search::field(&self.input, false, window, cx))
            .child(self.filters(w, label, cx))
            .child(
                div()
                    .id("search-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(move |_, window, cx| {
                        if focus.is_focused(window) {
                            window.blur(cx)
                        }
                    })
                    .mb(covered_bottom_for_window(window) + px(4.))
                    .child(menu::menu(rows)),
            )
    }
}

/// The search's project: all projects first (outside Files), then the open
/// projects, filtered and scrolling under the fixed header.
struct ProjectPicker {
    screen: WeakEntity<SearchScreen>,
    workspace: WeakEntity<Workspace>,
    input: Entity<TextInput>,
}

impl Render for ProjectPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (Some(screen), Some(w)) = (self.screen.upgrade(), self.workspace.upgrade()) else {
            return div();
        };
        let w = w.read(cx);
        let sheets = w.shell.sheets.clone();
        let files = screen.read(cx).scope == Scope::Files;
        let selected = if files {
            screen.read(cx).file_project.clone()
        } else {
            screen.read(cx).project.clone()
        };
        let open: Vec<&ProjectSummary> = projects(w).collect();
        let filtered = open.len() >= PROJECT_FILTER_FROM;
        let needle = if filtered {
            filter_needle(&self.input, cx)
        } else {
            String::new()
        };
        let matching: Vec<&ProjectSummary> = open
            .into_iter()
            .filter(|p| project_matches(p, &needle))
            .collect();
        let all =
            (!files && filter_matches("All projects", &needle)).then_some((None, "All projects"));
        let options = all.into_iter().chain(
            matching
                .iter()
                .map(|p| (Some(p.id.clone()), p.name.as_str())),
        );
        let mut rows = Vec::new();
        for (i, (id, name)) in options.enumerate() {
            let screen = self.screen.clone();
            let sheets = sheets.clone();
            rows.push(
                MenuChoice::new(("project-option", i), name.to_owned())
                    .icon("folder")
                    .checked(selected == id)
                    .on_click(move |_, _, cx| {
                        sheets.update(cx, |s, cx| s.dismiss(cx));
                        screen
                            .update(cx, |this, cx| this.pick_project(id.clone(), cx))
                            .ok();
                    })
                    .into_any_element(),
            );
        }
        if matching.is_empty() && !needle.is_empty() {
            rows.push(menu::hint("No matching projects", cx).into_any_element());
        }
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header(
                "Project",
                move |_, _, cx| sheets.update(cx, |s, cx| s.dismiss(cx)),
                cx,
            ))
            .when(filtered, |sheet| sheet.child(filter_field(&self.input, cx)))
            .child(
                div()
                    .id("project-options")
                    .max_h(list_max_height(window, usize::from(filtered)))
                    .overflow_y_scroll()
                    .child(sheet_menu(rows)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::sessions::sheets::tests::{open, project};
    use gpui::TestAppContext;

    #[gpui::test]
    fn a_project_picked_in_files_searches_its_files_and_leaves_the_session_filter(
        cx: &mut TestAppContext,
    ) {
        let (host, cx, _runtime) = open(cx, vec![project("app"), project("web"), project("docs")]);
        let screen = host.update_in(cx, |host, window, cx| {
            SearchScreen::view(host.workspace.downgrade(), window, cx)
                .downcast::<SearchScreen>()
                .unwrap()
        });
        screen.update(cx, |screen, cx| {
            screen.scope = Scope::Files;
            screen.refresh(cx);
            assert_eq!(screen.file_project.as_deref(), Some("app"), "the default");

            screen.pick_project(Some("web".into()), cx);
            assert_eq!(screen.file_project.as_deref(), Some("web"));
            assert_eq!(screen.project, None, "sessions stay unfiltered");

            screen.scope = Scope::Sessions;
            screen.refresh(cx);
            assert_eq!(screen.project, None);
            assert_eq!(screen.file_project, None);

            screen.scope = Scope::All;
            screen.pick_project(Some("docs".into()), cx);
            assert_eq!(screen.project.as_deref(), Some("docs"));
            assert_eq!(screen.file_project.as_deref(), Some("docs"));
        });
    }
}
