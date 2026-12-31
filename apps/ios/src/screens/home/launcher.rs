//! Home and New session render the same body (the desktop's
//! SingleAgentSessionView with forceNewSession): the branch chip, the project
//! overview and the composer; only the title differs.
use super::composer::{ComposerModel, ComposerView};
use crate::screens::sessions::layout::relative_time;
use crate::screens::sessions::store::{self, Workspace};
use crate::services::sessions::SessionSummary;
use crate::services::ui_state::SessionListSection;
use crate::shell::{PanelRoute, Route};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::menu::{self, MenuChoice, MenuRow};
use crate::ui::text_input::TextInput;
use crate::ui::{glyphs, icon, nav_bar, sheet_header};
use chrono::Utc;
use gpui::{
    div, linear_color_stop, linear_gradient, prelude::*, px, AnyElement, AnyView, App, Context,
    ElementId, Entity, IntoElement, WeakEntity, Window,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherKind {
    Home,
    NewSession,
}

const EDGE_FADE: f32 = 16.;

pub struct ProjectLauncherScreen {
    workspace: Entity<Workspace>,
    project_id: String,
    kind: LauncherKind,
    composer: Entity<ComposerView>,
}

impl ProjectLauncherScreen {
    pub fn new(
        workspace: Entity<Workspace>,
        project_id: String,
        kind: LauncherKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        let model: Entity<ComposerModel> = workspace.update(cx, |w, cx| w.draft(&project_id, cx));
        model.update(cx, |m, cx| m.load(cx));
        let weak = workspace.downgrade();
        let sender = model.clone();
        let composer = cx.new(|cx| {
            ComposerView::new(
                model,
                weak.clone(),
                move |window, cx| send(&weak, &sender, window, cx),
                window,
                cx,
            )
        });
        Self {
            workspace,
            project_id,
            kind,
            composer,
        }
    }

    fn overview(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let screens = store::screens(&self.workspace.downgrade(), window, cx);
        let workspace = self.workspace.read(cx);
        let scratch = workspace.is_scratch(&self.project_id);
        let name = if scratch {
            SessionListSection::Chats.title().to_owned()
        } else {
            workspace
                .project(&self.project_id)
                .map(|p| p.name.clone())
                .unwrap_or_default()
        };
        let mut recent: Vec<SessionSummary> = workspace
            .sessions()
            .into_iter()
            .filter(|s| s.project_id == self.project_id)
            .collect();
        recent.sort_by_key(|s| std::cmp::Reverse(s.updated_at));
        recent.truncate(8);
        let project_id = self.project_id.clone();
        let mut actions: Vec<AnyElement> =
            vec![quick_action("qa-new-session", "plus", "New session", cx)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let route = Route::NewSession {
                        project_id: project_id.clone(),
                    };
                    store::push(&this.workspace.downgrade(), route, window, cx);
                }))
                .into_any_element()];
        if screens.skills {
            let project_id = self.project_id.clone();
            actions.push(
                quick_action("qa-skills", "book-open", "Skills", cx)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let route = Route::Panel(PanelRoute::Skills {
                            project_id: project_id.clone(),
                        });
                        store::push(&this.workspace.downgrade(), route, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        if screens.gallery {
            let project_id = self.project_id.clone();
            actions.push(
                quick_action("qa-gallery", "images", "Gallery", cx)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let route = Route::Panel(PanelRoute::Gallery {
                            project_id: project_id.clone(),
                            session_id: None,
                        });
                        store::push(&this.workspace.downgrade(), route, window, cx);
                    }))
                    .into_any_element(),
            );
        }
        let recent_rows: Vec<AnyElement> = recent
            .iter()
            .enumerate()
            .map(|(index, session)| {
                let id = session.id.clone();
                let mut faded = p.t300;
                faded.a = 0.5;
                div()
                    .id(ElementId::Name(format!("recent-{index}").into()))
                    .mx(px(-8.))
                    .px(px(8.))
                    .min_h(px(44.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(6.))
                    .text_color(p.t300)
                    .active(|s| s.bg(p.muted))
                    .child(glyphs::agent_logo(&session.agent, 18., p.t300))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_style(TextStyle::new(15.))
                            .when(!session.has_title(), |t| t.opacity(0.6))
                            .child(
                                session
                                    .title
                                    .clone()
                                    .unwrap_or_else(|| "Untitled session".into()),
                            ),
                    )
                    .child(
                        div()
                            .text_style(TextStyle::new(12.))
                            .text_color(faded)
                            .child(relative_time(session.updated_at, Utc::now())),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let id = id.clone();
                        this.workspace
                            .update(cx, |w, cx| w.open_session(&id, window, cx));
                    }))
                    .into_any_element()
            })
            .collect();
        let mut header_color = p.t300;
        header_color.a = 0.7;
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(28.))
            .px(px(40.))
            .pt(px(36.))
            .pb(px(24.) + px(EDGE_FADE))
            .child(
                div()
                    .id("switch-project")
                    .mx(px(-4.))
                    .p(px(4.))
                    .min_h(px(44.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .text_color(p.t300)
                    .active(|s| s.bg(p.pressed))
                    .child(glyphs::folder_solid(18., header_color))
                    .child(
                        div()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_style(TextStyle::new(18.).weight(500.))
                            .child(name),
                    )
                    .child(div().opacity(0.5).child(icon("chevron-down", 15., p.t300)))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let view = ProjectSwitcher::view(
                            this.workspace.downgrade(),
                            this.project_id.clone(),
                            window,
                            cx,
                        );
                        let sheets = this.workspace.read(cx).shell.sheets.clone();
                        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(caption("Open", cx))
                    .children(actions),
            )
            .when(!recent_rows.is_empty(), |column| {
                column.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(caption("Recent", cx))
                        .children(recent_rows),
                )
            })
    }
}

/// Starts the session; the conversation opens when that screen exists, else the list.
fn send(
    workspace: &WeakEntity<Workspace>,
    model: &Entity<ComposerModel>,
    window: &mut Window,
    cx: &mut App,
) {
    let task = model.update(cx, |m, cx| m.send(cx));
    let workspace = workspace.clone();
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = handle.update(cx, |_, window, cx| match result {
            Ok(session) => {
                crate::screens::session::remember_start(
                    &session.id,
                    session.runtime,
                    session.location,
                    cx,
                );
                workspace
                    .update(cx, |w, cx| w.session_started(&session.id, cx))
                    .ok();
                let routes = if store::screens(&workspace, window, cx).session {
                    vec![Route::Session { id: session.id }]
                } else {
                    Vec::new()
                };
                store::reset(&workspace, routes, window, cx);
            }
            Err(error) => {
                workspace
                    .update(cx, |w, cx| {
                        w.toast("Failed to start session", Some(error.message), cx)
                    })
                    .ok();
            }
        });
    })
    .detach();
}

impl Render for ProjectLauncherScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let scratch = self.workspace.read(cx).is_scratch(&self.project_id);
        let workspace = self.workspace.downgrade();
        let back: crate::ui::Action = Box::new(move |_, cx| store::pop(&workspace, cx));
        let title = match self.kind {
            LauncherKind::Home => "Home",
            LauncherKind::NewSession => "New session",
        };
        let mut clear = p.bg;
        clear.a = 0.;
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(nav_bar(title, Some(back), None, cx))
            .when(!scratch, |screen| {
                // The branch chip opens Source Control once that panel exists.
                screen.child(
                    div()
                        .px(px(16.))
                        .pb(px(2.))
                        .flex()
                        .child(branch_chip("No branch", cx)),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("launcher-overview")
                            .size_full()
                            .overflow_y_scroll()
                            .child(self.overview(window, cx)),
                    )
                    // Rows fade out into the composer instead of being cut by its edge.
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(EDGE_FADE))
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(clear, 0.),
                                linear_color_stop(p.bg, 1.),
                            )),
                    ),
            )
            .child(self.composer.clone())
    }
}

/// `.chip`: the session's branch in a hairline frame.
fn branch_chip(branch: &str, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div().min_h(px(44.)).flex().items_center().child(
        div()
            .min_h(px(32.))
            .px(px(10.))
            .py(px(4.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .rounded(px(4.))
            .border_1()
            .border_color(p.border)
            .text_style(TextStyle::new(13.))
            .text_color(p.fg)
            .child(icon("git-branch", 15., p.fg))
            .child(branch.to_owned()),
    )
}

fn caption(text: &'static str, cx: &App) -> impl IntoElement {
    let mut color = cx.palette().t300;
    color.a = 0.6;
    div()
        .pb(px(6.))
        .text_style(TextStyle::new(12.5))
        .text_color(color)
        .child(text.to_uppercase())
}

/// `.qa`
fn quick_action(
    id: &'static str,
    glyph: &'static str,
    title: &'static str,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette();
    div()
        .id(id)
        .mx(px(-8.))
        .px(px(8.))
        .min_h(px(44.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(10.))
        .rounded(px(6.))
        .text_color(p.t300)
        .active(|s| s.bg(p.muted))
        .child(icon(glyph, 18., p.t300))
        .child(div().text_style(TextStyle::new(15.)).child(title))
}

/// The overview header's switcher: Chats, then open projects, filtered.
pub struct ProjectSwitcher {
    workspace: WeakEntity<Workspace>,
    current: String,
    input: Entity<TextInput>,
}

impl ProjectSwitcher {
    pub fn view(
        workspace: WeakEntity<Workspace>,
        current: String,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        let input = menu::search_input("Switch to project…", window, cx, false);
        cx.new(|cx| {
            cx.observe(&input, |_, _, cx| cx.notify()).detach();
            Self {
                workspace,
                current,
                input,
            }
        })
        .into()
    }

    fn switch_to(&self, project_id: String, window: &mut Window, cx: &mut App) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let sheets = workspace.read(cx).shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
        let route = match store::top(&self.workspace, cx) {
            Some(Route::NewSession { .. }) => Route::NewSession { project_id },
            _ => Route::Home { project_id },
        };
        store::replace_top(&self.workspace, route, window, cx);
    }
}

impl Render for ProjectSwitcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let Some(workspace) = self.workspace.upgrade() else {
            return div();
        };
        let workspace = workspace.read(cx);
        let needle = self.input.read(cx).content().trim().to_lowercase();
        let open: Vec<_> = workspace
            .projects()
            .open_projects
            .iter()
            .filter(|p| !workspace.is_scratch(&p.id))
            .cloned()
            .collect();
        let list: Vec<_> = open
            .iter()
            .filter(|p| {
                needle.is_empty()
                    || p.name.to_lowercase().contains(&needle)
                    || p.path.to_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        let current_is_scratch = workspace.is_scratch(&self.current);
        // Titled by the switcher's trigger: the current project's name, or Chats.
        let title = if current_is_scratch {
            SessionListSection::Chats.title().to_owned()
        } else {
            workspace.project_name(&self.current).unwrap_or_default()
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        if !current_is_scratch {
            rows.push(
                MenuChoice::new("switch-chats", SessionListSection::Chats.title())
                    .icon("message-square")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let target = cx.entity().downgrade();
                        this.workspace
                            .update(cx, |w, cx| {
                                w.open_scratch_chat(
                                    move |project_id, window, cx| {
                                        target
                                            .update(cx, |this, cx| {
                                                this.switch_to(project_id, window, cx)
                                            })
                                            .ok();
                                    },
                                    window,
                                    cx,
                                )
                            })
                            .ok();
                    }))
                    .into_any_element(),
            );
        }
        for (index, project) in list.iter().enumerate() {
            let id = project.id.clone();
            rows.push(
                MenuRow::new(ElementId::Name(format!("switch-{index}").into()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_to(id.clone(), window, cx)
                    }))
                    .child(icon("folder", 18., p.t300))
                    .child(menu::two_line(
                        project.name.clone(),
                        project.path.clone(),
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        if list.is_empty() && current_is_scratch {
            rows.push(
                menu::hint(
                    if open.is_empty() {
                        "No open projects"
                    } else {
                        "No matches"
                    },
                    cx,
                )
                .into_any_element(),
            );
        }
        let close = cx.listener(|this, _, _, cx| {
            if let Some(workspace) = this.workspace.upgrade() {
                let sheets = workspace.read(cx).shell.sheets.clone();
                sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
            }
        });
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header(title, close, cx))
            .child(
                div()
                    .px(px(10.))
                    .pt(px(2.))
                    .pb(px(6.))
                    .child(menu::search_field(&self.input, cx)),
            )
            .child(menu::menu(rows))
    }
}
