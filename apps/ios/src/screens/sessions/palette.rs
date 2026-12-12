//! "Where would you like to go?": the quick switcher (command-palette.tsx,
//! palette-navigation.ts). Browsing lists commands, sessions that need the
//! user, then a short recency list. Searching ranks commands, projects and
//! sessions: a title prefix beats a title substring beats a project-name-only
//! match.
use super::layout::{relative_time, LeadingMarker, RunState, StatusMarker};
use super::store::{self, Workspace};
use crate::services::projects::ProjectSummary;
use crate::services::sessions::SessionSummary;
use crate::shell::Route;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::menu::{self, MenuChoice, MenuRow};
use crate::ui::{glyphs, icon, sheet_header};
use chrono::{DateTime, Utc};
use domain_rules::palette::{
    rank_palette, Attention, PaletteEntry, PaletteSectionId, PaletteSessionKey,
};
use fluid_ui::text_input::TextInput;
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, Context, ElementId, Entity, IntoElement, Task,
    WeakEntity, Window,
};
use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum PaletteItem {
    NewChat,
    Session(Box<SessionSummary>, Option<Attention>),
    Project(String),
}

/// en.ts paletteSection* headings.
pub fn section_title(id: PaletteSectionId) -> &'static str {
    match id {
        PaletteSectionId::Commands => "Commands",
        PaletteSectionId::Attention => "Needs attention",
        PaletteSectionId::Recent => "Recent",
        PaletteSectionId::Projects => "Projects",
        PaletteSectionId::Sessions => "Sessions",
    }
}

pub const NEW_CHAT: &str = "New chat";

fn flag(session: &SessionSummary, last_viewed_at: Option<DateTime<Utc>>) -> Option<Attention> {
    if RunState::of(session) == RunState::NeedsInput {
        return Some(Attention::NeedsInput);
    }
    (StatusMarker::derive(session, last_viewed_at, false) == Some(StatusMarker::FailedUnread))
        .then_some(Attention::Failed)
}

/// `sessions`: non-archived, most recent first. `projects`: selectable (no scratch).
pub fn sections(
    query: &str,
    sessions: &[SessionSummary],
    projects: &[ProjectSummary],
    project_name: impl Fn(&str) -> Option<String>,
    viewed_at: &HashMap<String, DateTime<Utc>>,
) -> Vec<(PaletteSectionId, Vec<PaletteItem>)> {
    let flags: Vec<Option<Attention>> = sessions
        .iter()
        .map(|s| flag(s, viewed_at.get(&s.id).copied()))
        .collect();
    let titles: Vec<String> = sessions
        .iter()
        .map(|s| s.title.clone().unwrap_or_default())
        .collect();
    let project_names: Vec<Option<String>> = sessions
        .iter()
        .map(|s| project_name(&s.project_id))
        .collect();
    let keys: Vec<PaletteSessionKey<'_>> = (0..sessions.len())
        .map(|index| PaletteSessionKey {
            title: &titles[index],
            project_name: project_names[index].as_deref(),
            attention: flags[index],
        })
        .collect();
    let project_labels: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
    rank_palette(query, &[NEW_CHAT], &project_labels, &keys)
        .into_iter()
        .map(|section| {
            let items = section
                .entries
                .into_iter()
                .map(|entry| match entry {
                    PaletteEntry::Command(_) => PaletteItem::NewChat,
                    PaletteEntry::Project(index) => {
                        PaletteItem::Project(projects[index].id.clone())
                    }
                    PaletteEntry::Session(index) => {
                        PaletteItem::Session(Box::new(sessions[index].clone()), flags[index])
                    }
                })
                .collect();
            (section.id, items)
        })
        .collect()
}

/// Held and found sessions, once each, newest first.
pub fn merged(held: &[SessionSummary], found: &[SessionSummary]) -> Vec<SessionSummary> {
    let mut by_id: HashMap<String, SessionSummary> = HashMap::new();
    for session in found.iter().chain(held) {
        by_id.insert(session.id.clone(), session.clone());
    }
    let mut all: Vec<SessionSummary> = by_id.into_values().collect();
    all.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
    all
}

/// What a row shows besides its item: the project name, the session's marker.
#[derive(Default)]
struct Shown {
    name: String,
    marker: Option<LeadingMarker>,
}

pub struct SearchPalette {
    workspace: WeakEntity<Workspace>,
    input: Entity<TextInput>,
    query: String,
    /// The host's matches for `query` (it holds sessions the phone does not).
    found: Vec<SessionSummary>,
    search: Option<Task<()>>,
}

impl SearchPalette {
    pub fn view(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut App) -> AnyView {
        let input = menu::search_input("Where would you like to go?", window, cx, false);
        cx.new(|cx| {
            cx.observe(&input, |this: &mut Self, input, cx| {
                let query = input.read(cx).content().to_owned();
                if query != this.query {
                    this.query = query;
                    this.schedule_search(cx);
                }
                cx.notify();
            })
            .detach();
            if let Some(workspace) = workspace.upgrade() {
                cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
            }
            Self {
                workspace,
                input,
                query: String::new(),
                found: Vec::new(),
                search: None,
            }
        })
        .into()
    }

    fn schedule_search(&mut self, cx: &mut Context<Self>) {
        let needle = self.query.trim().to_owned();
        if needle.is_empty() {
            self.found.clear();
            self.search = None;
            return;
        }
        let workspace = self.workspace.clone();
        self.search = Some(cx.spawn(async move |this, cx| {
            // Settle on the typed text before asking the host.
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let Ok(task) = workspace.update(cx, |w, cx| w.search(needle, cx)) else {
                return;
            };
            let found = task.await;
            this.update(cx, |this, cx| {
                this.found = found;
                cx.notify();
            })
            .ok();
        }));
    }

    fn dismiss(&self, cx: &mut App) {
        if let Some(workspace) = self.workspace.upgrade() {
            let sheets = workspace.read(cx).shell.sheets.clone();
            sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
        }
    }

    fn row(
        &self,
        item: &PaletteItem,
        shown: &Shown,
        highlighted: bool,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        match item {
            PaletteItem::NewChat => MenuChoice::new("palette-new-chat", NEW_CHAT)
                .icon("square-pen")
                .highlighted(highlighted)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss(cx);
                    let target = this.workspace.clone();
                    this.workspace
                        .update(cx, |w, cx| {
                            w.open_scratch_chat(
                                move |project_id, window, cx| {
                                    store::push(
                                        &target,
                                        Route::NewSession { project_id },
                                        window,
                                        cx,
                                    );
                                },
                                window,
                                cx,
                            )
                        })
                        .ok();
                }))
                .into_any_element(),
            PaletteItem::Project(id) => {
                let name = shown.name.clone();
                let id = id.clone();
                MenuRow::new(ElementId::Name(format!("palette-project-{index}").into()))
                    .highlighted(highlighted)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.dismiss(cx);
                        let route = Route::Home {
                            project_id: id.clone(),
                        };
                        store::push(&this.workspace, route, window, cx);
                    }))
                    .child(div().opacity(0.7).child(icon("folder", 16., p.t300)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(name),
                    )
                    .into_any_element()
            }
            PaletteItem::Session(session, _) => {
                let marker = shown.marker.clone().unwrap_or(LeadingMarker::Status(None));
                let project = shown.name.clone();
                let id = session.id.clone();
                let trailing: AnyElement = if session.is_running {
                    glyphs::activity(session.awaiting_input, 15., &p)
                } else {
                    div()
                        .text_style(TextStyle::new(12.5))
                        .text_color(p.t300)
                        .child(relative_time(session.updated_at, Utc::now()))
                        .into_any_element()
                };
                MenuRow::new(ElementId::Name(format!("palette-session-{index}").into()))
                    .highlighted(highlighted)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.dismiss(cx);
                        let id = id.clone();
                        this.workspace
                            .update(cx, |w, cx| w.open_session(&id, window, cx))
                            .ok();
                    }))
                    .child(
                        div()
                            .w(px(18.))
                            .flex()
                            .justify_center()
                            .child(glyphs::leading_marker(&marker, 16., &p, p.bg)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .child(
                                div()
                                    .text_color(p.fg)
                                    .flex_none()
                                    .max_w_full()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(session.display_title().to_owned()),
                            )
                            .child(
                                div()
                                    .text_color(p.t300)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(format!(" · {project}")),
                            ),
                    )
                    .child(trailing)
                    .into_any_element()
            }
        }
    }
}

impl Render for SearchPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(workspace) = self.workspace.upgrade() else {
            return div();
        };
        let workspace = workspace.read(cx);
        let held = workspace.sessions();
        let needle = self.query.trim().to_owned();
        let sessions = if needle.is_empty() {
            held
        } else {
            merged(&held, &self.found)
        };
        let selectable: Vec<ProjectSummary> = workspace
            .projects()
            .open_projects
            .iter()
            .filter(|p| !workspace.is_scratch(&p.id))
            .cloned()
            .collect();
        let sections = sections(
            &self.query,
            &sessions,
            &selectable,
            |id| workspace.project_name(id),
            &workspace.preferences().viewed_at,
        );
        // What each row shows of the workspace, read before the rows are built.
        let shown: Vec<Vec<Shown>> = sections
            .iter()
            .map(|(_, items)| {
                items
                    .iter()
                    .map(|item| match item {
                        PaletteItem::NewChat => Shown::default(),
                        PaletteItem::Project(id) => Shown {
                            name: workspace
                                .project(id)
                                .map(|p| p.name.clone())
                                .unwrap_or_else(|| id.clone()),
                            marker: None,
                        },
                        PaletteItem::Session(session, _) => Shown {
                            name: workspace
                                .project_name(&session.project_id)
                                .unwrap_or_default(),
                            marker: Some(workspace.leading_marker(session, false)),
                        },
                    })
                    .collect()
            })
            .collect();
        let mut rows: Vec<AnyElement> = Vec::new();
        if sections.is_empty() {
            rows.push(menu::hint("No matching destinations", cx).into_any_element());
        }
        let mut index = 0;
        for (section_index, (id, items)) in sections.iter().enumerate() {
            rows.push(menu::label(section_title(*id), cx).into_any_element());
            for (item_index, item) in items.iter().enumerate() {
                let highlighted = section_index == 0 && item_index == 0;
                rows.push(self.row(
                    item,
                    &shown[section_index][item_index],
                    highlighted,
                    index,
                    cx,
                ));
                index += 1;
            }
        }
        let close = cx.listener(|this, _, _, cx| this.dismiss(cx));
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .size_full()
            .flex()
            .flex_col()
            // command-palette.tsx titles its dialog "Search" (for screen readers); the phone shows it.
            .child(sheet_header("Search", close, cx))
            .child(
                div()
                    .px(px(10.))
                    .pt(px(2.))
                    .pb(px(6.))
                    .child(menu::search_field(&self.input, cx)),
            )
            .child(
                div()
                    .id("palette-results")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(menu::menu(rows)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screens::sessions::layout::tests::session;

    fn ids(items: &[PaletteItem]) -> Vec<String> {
        items
            .iter()
            .map(|item| match item {
                PaletteItem::NewChat => "new-chat".to_owned(),
                PaletteItem::Session(s, _) => s.id.clone(),
                PaletteItem::Project(id) => format!("project:{id}"),
            })
            .collect()
    }

    #[test]
    fn browsing_lists_what_needs_attention_then_recent_sessions() {
        let mut waiting = session("w", "p", "Waiting", 3);
        waiting.awaiting_input = true;
        let mut failed = session("f", "p", "Failed", 2);
        failed.status = "failed".into();
        let sessions = vec![session("a", "p", "A", 0), failed, waiting];
        let result = sections("", &sessions, &[], |_| None, &HashMap::new());
        assert_eq!(
            result.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [
                PaletteSectionId::Commands,
                PaletteSectionId::Attention,
                PaletteSectionId::Recent
            ]
        );
        assert_eq!(ids(&result[1].1), ["w", "f"]);
        assert_eq!(ids(&result[2].1), ["a"]);
    }

    #[test]
    fn searching_ranks_title_prefixes_over_substrings_over_project_names() {
        let sessions = vec![
            session("s1", "shop", "Fix cart", 0),
            session("s2", "other", "Cart badge", 1),
            session("s3", "other", "Discount", 2),
        ];
        let projects = vec![ProjectSummary {
            id: "shop".into(),
            name: "Cart service".into(),
            path: "/shop".into(),
            is_git_repository: true,
            badge_color: None,
        }];
        let name = |id: &str| (id == "other").then(|| "Cartography".to_owned());
        let result = sections("cart", &sessions, &projects, name, &HashMap::new());
        assert_eq!(
            result.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            [PaletteSectionId::Projects, PaletteSectionId::Sessions]
        );
        assert_eq!(ids(&result[0].1), ["project:shop"]);
        assert_eq!(ids(&result[1].1), ["s2", "s1", "s3"]);
        assert_eq!(
            ids(&sections("new", &sessions, &[], |_| None, &HashMap::new())[0].1),
            ["new-chat"]
        );
        assert!(merged(&sessions[..1], &sessions).len() == 3);
    }
}
