//! The Skills screen (SwiftUI app: Skills/SkillsScreen.swift;
//! skills/skills-panel.tsx): the project's workspace skills and the user's
//! global ones, searchable and filtered by scope and provider. A workspace
//! skill the file tree can show opens the dock's Files there; the desktop's
//! "open the folder on disk" has no phone counterpart, so other cards are
//! not tappable.
use crate::screens::dock::{self, DockContext, DockPanel, Panels};
use crate::services::skills::{self, Counts, SkillFilter, SkillProvider, SkillScope};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::search_field::bare_input;
use crate::ui::{icon, nav_bar};
use fluid_ui::text_input::TextInput;
use gpui::{div, prelude::*, px, App, Context, Entity, IntoElement, SharedString, Task, Window};
use server_contract::SkillSummary;
use std::rc::Rc;

pub struct SkillsScreen {
    panels: Rc<Panels>,
    project_id: String,
    workspace_path: Option<String>,
    skills: Vec<SkillSummary>,
    loading: bool,
    shows_hidden: bool,
    query: Entity<TextInput>,
    scope: Option<SkillScope>,
    provider: Option<SkillProvider>,
    _load: Task<()>,
}

impl SkillsScreen {
    pub fn new(panels: Rc<Panels>, project_id: String, cx: &mut Context<Self>) -> Self {
        let query = bare_input("Search skills", cx);
        cx.observe(&query, |_, _, cx| cx.notify()).detach();
        let (service, project) = (panels.skills.clone(), project_id.clone());
        let load = cx.spawn(async move |this, cx| {
            let workspace = service.workspace_path(&project).await.ok().flatten();
            let hidden = service.shows_hidden_entries().await.unwrap_or(false);
            // As on the desktop, a failed scan reads as no skills.
            let found = service
                .skills(workspace.as_deref())
                .await
                .unwrap_or_default();
            this.update(cx, |this, cx| {
                this.workspace_path = workspace;
                this.shows_hidden = hidden;
                this.skills = found;
                this.loading = false;
                cx.notify();
            })
            .ok();
        });
        Self {
            panels,
            project_id,
            workspace_path: None,
            skills: Vec::new(),
            loading: true,
            shows_hidden: false,
            query,
            scope: None,
            provider: None,
            _load: load,
        }
    }

    fn filter(&self, cx: &App) -> SkillFilter {
        SkillFilter {
            query: self.query.read(cx).content().to_owned(),
            scope: self.scope,
            provider: self.provider,
        }
    }

    /// `.sk-head`: search and the two segmented filters.
    fn filters(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let counts = Counts::new(&self.skills);
        let mut scopes = vec![(None, "All".to_owned(), None)];
        scopes.extend(
            SkillScope::ALL.map(|s| (Some(s), s.label().to_owned(), Some(counts.scope(s)))),
        );
        let mut providers = vec![(None, "All".to_owned(), None)];
        providers.extend(
            counts
                .providers
                .iter()
                .map(|(p, n)| (Some(*p), p.label().to_owned(), Some(*n))),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(16.))
            .pt(px(4.))
            .pb(px(12.))
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .px(px(10.))
                    .h(px(44.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(p.border)
                    .child(icon("search", 17., p.t300))
                    .child(
                        div()
                            .flex_1()
                            .text_style(TextStyle::new(15.))
                            .child(self.query.clone()),
                    ),
            )
            .child(segmented(
                "scope",
                self.scope,
                scopes,
                cx,
                cx.listener(|this, value, _, cx| {
                    this.scope = *value;
                    cx.notify();
                }),
            ))
            .child(segmented(
                "provider",
                self.provider,
                providers,
                cx,
                cx.listener(|this, value, _, cx| {
                    this.provider = *value;
                    cx.notify();
                }),
            ))
    }

    fn list(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let filter = self.filter(cx);
        let visible: Vec<SkillSummary> = filter.apply(&self.skills).into_iter().cloned().collect();
        if visible.is_empty() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .px(px(30.))
                .py(px(90.))
                .text_center()
                .text_color(p.t300)
                .child(div().opacity(0.5).child(icon("book-open", 28., p.t300)))
                .child(
                    div()
                        .text_style(TextStyle::new(15.))
                        .text_color(p.fg)
                        .child(if self.skills.is_empty() { "No skills found" } else { "No matching skills" }),
                )
                .child(
                    div()
                        .opacity(0.7)
                        .text_style(TextStyle::new(12.5).line_height(1.6))
                        .child("Looked in the workspace .claude / .agents / skills folders and your global ~/.claude, ~/.agents, ~/.codex skills."),
                )
                .into_any_element();
        }
        let mut column = div().flex().flex_col().gap(px(12.)).p(px(16.));
        for skill in visible {
            column = column.child(self.card(&skill, cx));
        }
        div()
            .id("skills-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(column)
            .into_any_element()
    }

    /// `.skcard`
    fn card(&mut self, skill: &SkillSummary, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let reveal = skills::reveal_path(skill, self.workspace_path.as_deref(), self.shows_hidden)
            // The tree's paths are relative to the checkout root, without the leading "/".
            .map(|path| path.trim_start_matches('/').to_owned());
        let badge = |text: &'static str| {
            div()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .border_1()
                .border_color(p.border)
                .text_style(TextStyle::new(11.))
                .text_color(p.fg)
                .child(text)
        };
        let description = if skill.description.is_empty() {
            div().italic().opacity(0.6).child("No description")
        } else {
            div().line_clamp(3).child(skill.description.clone())
        };
        let card = div()
            .id(SharedString::from(format!("skill:{}", skill.id)))
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .py(px(12.))
            .w_full()
            .rounded(px(8.))
            .bg(p.bg)
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("book-open", 16., p.t300))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_style(TextStyle::new(15.).weight(500.))
                            .text_color(p.fg)
                            .child(skill.name.clone()),
                    ),
            )
            .child(
                description
                    .text_style(TextStyle::new(13.).line_height(1.6))
                    .text_color(p.t300),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .child(badge(skills::scope(skill).label()))
                    .child(badge(skills::provider(skill).label())),
            );
        match reveal {
            Some(path) => card
                .active(|s| s.bg(p.pressed))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mut context =
                        DockContext::new(this.project_id.clone(), None, Some(DockPanel::Files));
                    context.reveal_path = Some(path.clone());
                    dock::present(&this.panels, context, cx);
                }))
                .into_any_element(),
            None => card.into_any_element(),
        }
    }
}

impl Render for SkillsScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let panels = self.panels.clone();
        let bar = nav_bar(
            "Skills",
            Some(Box::new(move |_, cx| panels.back(cx))),
            None,
            cx,
        );
        let body = if self.loading {
            div()
                .flex_1()
                .p(px(16.))
                .flex()
                .flex_row()
                .items_start()
                .gap(px(8.))
                .text_style(TextStyle::new(14.))
                .text_color(p.t300)
                .child(fluid_ui::spinner::spinner(p.t300, 16.))
                .child("Scanning skills…")
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(self.filters(cx))
                .child(self.list(cx))
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(bar)
            .child(body)
    }
}

/// `.segf`: a segmented filter whose options may carry a count.
fn segmented<T: Copy + PartialEq + 'static>(
    id: &'static str,
    selection: T,
    options: Vec<(T, String, Option<usize>)>,
    cx: &App,
    on_select: impl Fn(&T, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = cx.palette().clone();
    let on_select = Rc::new(on_select);
    div().id(id).overflow_x_scroll().child(
        div()
            .flex()
            .flex_row()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(4.))
            .border_1()
            .border_color(p.border)
            .children(options.into_iter().enumerate().map(
                move |(index, (value, label, count))| {
                    let on = value == selection;
                    let on_select = on_select.clone();
                    div()
                        .id((id, index))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_center()
                        .gap(px(4.))
                        .px(px(10.))
                        .min_w(px(44.))
                        .min_h(px(44.))
                        .rounded(px(4.))
                        .when(on, |o| o.bg(p.muted))
                        .text_style(TextStyle::new(13.))
                        .text_color(if on { p.fg } else { p.t300 })
                        .child(label)
                        .when_some(count, |o, count| {
                            o.child(div().opacity(0.5).child(count.to_string()))
                        })
                        .on_click(move |_, window, cx| on_select(&value, window, cx))
                },
            )),
    )
}
