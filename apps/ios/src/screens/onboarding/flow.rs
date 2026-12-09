//! The desktop's first-run steps (onboarding/*): welcome, then agent,
//! capabilities, theme and workspace, run against the paired desktop
//! (SwiftUI app: Onboarding/OnboardingFlow.swift).
use super::folder_picker::FolderPickerScreen;
use crate::screens::sessions::store::Workspace;
use crate::services::composer::AgentKind;
use crate::services::onboarding::{install_guide, Detection, InstallStatus};
use crate::services::projects::ProjectSummary;
use crate::shell::Route;
use crate::theme::{Appearance, TextStyle, TextStyled, Theme, ThemeExt};
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::{glyphs, icon, icon_button, BigButton};
use gpui::{
    div, prelude::*, px, rgb, AnyElement, App, ClipboardItem, Context, ElementId, Entity, Hsla,
    IntoElement, SharedString, StyledText, Task, WeakEntity, Window, WindowAppearance,
};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Agent,
    Capabilities,
    Theme,
    Workspace,
}

impl Step {
    pub const ALL: [Self; 4] = [
        Self::Agent,
        Self::Capabilities,
        Self::Theme,
        Self::Workspace,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    fn next(self) -> Option<Self> {
        Self::ALL.get(self.index() + 1).copied()
    }
}

/// The look the theme step picks (`chro.appearance.theme`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeChoice {
    Dark,
    Light,
    System,
}

impl ThemeChoice {
    fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::System => "System",
        }
    }
}

/// Where the flow is: the welcome page, a step, or the folder picker over the last step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Welcome,
    Step(Step),
    FolderPicker,
}

/// Called when onboarding ends: with the opened project's Home, or none.
pub type OnFinish = Rc<dyn Fn(Option<Route>, &mut Window, &mut App)>;

pub struct OnboardingFlow {
    workspace: Entity<Workspace>,
    on_finish: OnFinish,
    path: Vec<Page>,
    selected_agent: Option<AgentKind>,
    install: Option<InstallStatus>,
    checking: Option<Task<()>>,
    skill_capability: bool,
    command_capability: bool,
    theme: ThemeChoice,
    folder_picker: Option<Entity<FolderPickerScreen>>,
}

impl OnboardingFlow {
    pub fn new(
        workspace: Entity<Workspace>,
        start_at: Option<Step>,
        on_finish: OnFinish,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&workspace, |_, _, cx| cx.notify()).detach();
        let mut path = vec![Page::Welcome];
        if let Some(start) = start_at {
            path.extend(
                Step::ALL
                    .into_iter()
                    .take(start.index() + 1)
                    .map(Page::Step),
            );
        }
        let mut flow = Self {
            workspace,
            on_finish,
            path,
            selected_agent: None,
            install: None,
            checking: None,
            skill_capability: true,
            command_capability: true,
            theme: ThemeChoice::System,
            folder_picker: None,
        };
        if start_at.is_some() {
            flow.check_install(cx);
        }
        flow
    }

    fn page(&self) -> Page {
        *self.path.last().unwrap_or(&Page::Welcome)
    }

    fn go(&mut self, page: Page, cx: &mut Context<Self>) {
        if page == Page::Step(Step::Agent) && self.install.is_none() {
            self.check_install(cx);
        }
        self.path.push(page);
        cx.notify();
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        if self.path.len() > 1 {
            self.path.pop();
        }
        cx.notify();
    }

    fn next(&mut self, after: Step, cx: &mut Context<Self>) {
        if let Some(step) = after.next() {
            self.go(Page::Step(step), cx);
        }
    }

    fn check_install(&mut self, cx: &mut Context<Self>) {
        let onboarding = self.workspace.read(cx).services.onboarding.clone();
        self.checking = Some(cx.spawn(async move |this, cx| {
            let status = onboarding.install_status().await.ok();
            this.update(cx, |this, cx| {
                this.install = status;
                this.checking = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Agent step: save the default agent and continue.
    fn confirm_agent(&mut self, cx: &mut Context<Self>) {
        let Some(agent) = self.selected_agent.clone() else {
            return;
        };
        let onboarding = self.workspace.read(cx).services.onboarding.clone();
        cx.spawn(async move |this, cx| {
            let _ = onboarding.set_default_agent(&agent).await;
            this.update(cx, |this, cx| this.next(Step::Agent, cx)).ok();
        })
        .detach();
    }

    /// Skip, "I've done this before", or a workspace opened (then land on its Home).
    fn finish(&mut self, landing: Option<Route>, window: &mut Window, cx: &mut Context<Self>) {
        let onboarding = self.workspace.read(cx).services.onboarding.clone();
        let on_finish = self.on_finish.clone();
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let _ = onboarding.complete().await;
            let _ = handle.update(cx, |_, window, cx| on_finish(landing, window, cx));
        })
        .detach();
    }

    fn set_theme(&mut self, choice: ThemeChoice, window: &mut Window, cx: &mut Context<Self>) {
        self.theme = choice;
        let appearance = match choice {
            ThemeChoice::Dark => Appearance::Dark,
            ThemeChoice::Light => Appearance::Light,
            ThemeChoice::System => match window.appearance() {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
                _ => Appearance::Light,
            },
        };
        cx.set_global(Theme::new(appearance));
        cx.refresh_windows();
    }

    fn open_folder_picker(&mut self, cx: &mut Context<Self>) {
        let flow = cx.entity().downgrade();
        let cancel = flow.clone();
        let picker = cx.new(|cx| {
            FolderPickerScreen::new(
                self.workspace.clone(),
                Rc::new(move |_, cx| {
                    cancel.update(cx, |this, cx| this.back(cx)).ok();
                }),
                Rc::new(move |project: ProjectSummary, window, cx| {
                    flow.update(cx, |this, cx| {
                        let route = Route::Home {
                            project_id: project.id,
                        };
                        this.finish(Some(route), window, cx)
                    })
                    .ok();
                }),
                cx,
            )
        });
        self.folder_picker = Some(picker);
        self.go(Page::FolderPicker, cx);
    }
}

impl Render for OnboardingFlow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let body = match self.page() {
            Page::Welcome => self.welcome(cx).into_any_element(),
            Page::Step(step) => self.step(step, window, cx).into_any_element(),
            Page::FolderPicker => match &self.folder_picker {
                Some(picker) => picker.clone().into_any_element(),
                None => div().into_any_element(),
            },
        };
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .size_full()
            .bg(p.bg)
            .child(body)
    }
}

impl OnboardingFlow {
    fn welcome(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let has_recents = !self.workspace.read(cx).projects().recents.is_empty();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(div().flex_1())
            .child(
                div()
                    .px(px(28.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .size(px(64.))
                            .rounded(px(16.))
                            .bg(p.bg90)
                            .border_1()
                            .border_color(p.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(glyphs::chro_symbol(36.)),
                    )
                    .child(
                        div()
                            .pt(px(18.))
                            .text_style(TextStyle::new(30.).weight(600.))
                            .text_color(p.fg)
                            .child("Welcome to Chro"),
                    )
                    .child(
                        div()
                            .pt(px(12.))
                            .text_center()
                            .text_style(TextStyle::new(15.).line_height(1.625))
                            .text_color(p.t300)
                            .child("Run your coding agents as real teammates: assign a task, watch it work in an isolated worktree, review the diff. Four quick steps."),
                    ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .px(px(20.))
                    .pt(px(10.))
                    .pb(px(8.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        BigButton::new("onboarding-start", "Get started")
                            .on_click(cx.listener(|this, _, _, cx| this.go(Page::Step(Step::Agent), cx))),
                    )
                    .when(has_recents, |footer| {
                        footer.child(
                            div()
                                .id("onboarding-done-before")
                                .min_h(px(44.))
                                .px(px(8.))
                                .flex()
                                .items_center()
                                .text_style(TextStyle::new(13.5))
                                .text_color(p.t300)
                                .active(|s| s.opacity(0.6))
                                .child("I've done this before →")
                                .on_click(cx.listener(|this, _, window, cx| this.finish(None, window, cx))),
                        )
                    }),
            )
    }

    /// The frame every numbered step shares: navigation, progress, title and the call to action.
    fn step(
        &mut self,
        step: Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let index = step.index();
        let (title, message) = match step {
            Step::Agent => (
                "Pick your coding agent",
                "Chro detects the CLI agents already on your machine. Choose a default. You can install any that are missing and switch any time.",
            ),
            Step::Capabilities => (
                "Set up your agents",
                "Choose what to set up so agents can hand work to each other through Chro, and so you can drive Chro from your own terminal.",
            ),
            Step::Theme => (
                "Make it feel like home",
                "Pick the look you'll stare at for hours. Changes preview instantly.",
            ),
            Step::Workspace => (
                "Open your first project",
                "Point Chro at a local repo. This is where your agents will work.",
            ),
        };
        let progress: Vec<AnyElement> = (0..Step::ALL.len())
            .map(|i| {
                let color = if i == index {
                    p.fg
                } else {
                    let mut c = p.t300;
                    c.a = if i < index { 0.7 } else { 0.25 };
                    c
                };
                div()
                    .w(px(if i == index { 32. } else { 20. }))
                    .h(px(4.))
                    .rounded(px(2.))
                    .bg(color)
                    .into_any_element()
            })
            .collect();
        let content = match step {
            Step::Agent => self.agent_content(cx).into_any_element(),
            Step::Capabilities => self.capabilities_content(cx).into_any_element(),
            Step::Theme => self.theme_content(cx).into_any_element(),
            Step::Workspace => self.workspace_content(cx).into_any_element(),
        };
        let footer: AnyElement = match step {
            Step::Agent => BigButton::new("onboarding-continue", "Continue")
                .enabled(self.selected_agent.is_some())
                .on_click(cx.listener(|this, _, _, cx| this.confirm_agent(cx)))
                .into_any_element(),
            Step::Workspace => div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(footnote("Open a project to finish", cx))
                .child(
                    BigButton::new("onboarding-open-folder", "Open a folder")
                        .on_click(cx.listener(|this, _, _, cx| this.open_folder_picker(cx))),
                )
                .into_any_element(),
            other => BigButton::new("onboarding-continue", "Continue")
                .on_click(cx.listener(move |this, _, _, cx| this.next(other, cx)))
                .into_any_element(),
        };
        let _ = window;
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(48.))
                    .px(px(4.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.))
                    .child(icon_button(
                        "onboarding-back",
                        "chevron-left-sw2_2",
                        cx,
                        cx.listener(|this, _, _, cx| this.back(cx)),
                    ))
                    .child(div().flex_1())
                    .child(if step != Step::Workspace {
                        div()
                            .id("onboarding-skip")
                            .min_h(px(44.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .text_style(TextStyle::new(16.))
                            .text_color(p.primary)
                            .active(|s| s.opacity(0.6))
                            .child("Skip")
                            .on_click(
                                cx.listener(|this, _, window, cx| this.finish(None, window, cx)),
                            )
                            .into_any_element()
                    } else {
                        div().size(px(44.)).into_any_element()
                    }),
            )
            .child(
                div()
                    .px(px(20.))
                    .pt(px(4.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .children(progress)
                    .child(
                        div()
                            .pl(px(8.))
                            .text_style(TextStyle::new(12.).weight(500.))
                            .text_color(p.t300)
                            .child(format!("{} of {}", index + 1, Step::ALL.len())),
                    ),
            )
            .child(
                div()
                    .px(px(20.))
                    .pt(px(14.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_style(TextStyle::new(22.).weight(600.))
                            .text_color(p.fg)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_style(TextStyle::new(14.).line_height(1.625))
                            .text_color(p.t300)
                            .child(message),
                    ),
            )
            .child(
                div()
                    .id("onboarding-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(div().px(px(20.)).pt(px(18.)).pb(px(12.)).child(content)),
            )
            .child(div().px(px(20.)).pt(px(10.)).pb(px(8.)).child(footer))
    }

    fn detection(
        &self,
        detection: Option<Detection>,
        agent: Option<&AgentKind>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        match detection {
            None => fluid_ui::spinner::spinner(p.t300, 16.).into_any_element(),
            _ if self.checking.is_some() => {
                fluid_ui::spinner::spinner(p.t300, 16.).into_any_element()
            }
            Some(Detection::Installed { .. }) => div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .text_style(TextStyle::new(12.5).weight(500.))
                .text_color(p.emerald500)
                .child(icon("check", 14., p.emerald500))
                .child("Installed")
                .into_any_element(),
            Some(Detection::NotInstalled) => match agent {
                Some(agent) => {
                    let url = install_guide(agent);
                    div()
                        .id(ElementId::Name(format!("guide-{}", agent.raw()).into()))
                        .h(px(36.))
                        .px(px(12.))
                        .flex()
                        .items_center()
                        .rounded(px(4.))
                        .bg(p.bg)
                        .border_1()
                        .border_color(p.border)
                        .text_style(TextStyle::new(13.))
                        .text_color(p.fg)
                        .active(|s| s.opacity(0.7))
                        .child("Install guide")
                        .on_click(move |_, _, cx| cx.open_url(url))
                        .into_any_element()
                }
                None => div()
                    .text_style(TextStyle::new(12.5))
                    .text_color(p.t300)
                    .child("Not installed")
                    .into_any_element(),
            },
        }
    }

    fn agent_content(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let git = self.install.as_ref().map(|i| i.git.clone());
        let git_detail = match (&git, self.install.is_some()) {
            (
                Some(Detection::Installed {
                    version: Some(version),
                }),
                _,
            ) => format!("Detected · v{version}"),
            (Some(Detection::Installed { version: None }), _) | (_, false) => {
                "Version control system".to_owned()
            }
            _ => "Not installed".to_owned(),
        };
        let git_trailing = self.detection(git, None, cx);
        let agents = [
            ("CLAUDE_CODE", "Anthropic CLI agent", 22.),
            ("CODEX", "OpenAI CLI agent", 20.),
            ("PI", "pi CLI agent", 20.),
            ("GEMINI", "Google CLI agent", 20.),
            ("GROK", "xAI CLI agent", 20.),
            ("ANTIGRAVITY", "Google CLI agent", 20.),
            ("HERMES", "Nous Research agent", 20.),
        ];
        let cards: Vec<AnyElement> = agents
            .into_iter()
            .map(|(raw, fallback, logo)| {
                let agent = AgentKind(raw.into());
                let detection = self.install.as_ref().map(|i| i.agent(&agent));
                let detail = match &detection {
                    Some(Detection::Installed {
                        version: Some(version),
                    }) => format!("Detected · v{version}"),
                    Some(Detection::NotInstalled) => "Not installed".to_owned(),
                    _ => fallback.to_owned(),
                };
                let selected = self.selected_agent.as_ref() == Some(&agent);
                let trailing = self.detection(detection, Some(&agent), cx);
                let pick = agent.clone();
                card(selected, cx)
                    .child(
                        div()
                            .id(ElementId::Name(format!("agent-{raw}").into()))
                            .flex_1()
                            .min_w_0()
                            .min_h(px(44.))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(12.))
                            .child(radio(selected, cx))
                            .child(
                                div()
                                    .size(px(32.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(glyphs::agent_logo(&agent, logo, p.t300)),
                            )
                            .child(card_text(agent.display_name(), detail, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.selected_agent = Some(pick.clone());
                                cx.notify();
                            })),
                    )
                    .child(trailing)
                    .into_any_element()
            })
            .collect();
        div()
            .flex()
            .flex_col()
            .child(caption("Tools", cx))
            .child(
                card(false, cx)
                    .child(div().size(px(32.)).flex().items_center().justify_center().child(icon("git-branch", 20., p.t300)))
                    .child(card_text("Git".to_owned(), git_detail, cx))
                    .child(git_trailing),
            )
            .child(div().pt(px(14.)).child(caption("Agent", cx)))
            .children(cards)
            .child(div().pt(px(6.)).child(footnote(
                "Not installed? Follow the agent's own install guide, then come back: Chro picks it up automatically. You'll sign in the first time you run the agent's CLI.",
                cx,
            )))
    }

    fn capabilities_content(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let skill = self.capability_card(
            "capability-skill",
            "book-open",
            "Teach agents to use chro",
            self.skill_capability,
            vec![
                ("Adds a short skill to Claude Code and Codex. It tells them when to hand work to another session, wait for it, or answer its approvals, and to load the commands with ", false),
                ("chro skill show", true),
                (". Agents outside Chro can see it too.", false),
            ],
            Some("Run this in a terminal to install it:"),
            "chro skill install",
            |this, on| this.skill_capability = on,
            cx,
        );
        let command = self.capability_card(
            "capability-command",
            "terminal",
            "Use chro from your terminal",
            self.command_capability,
            vec![
                ("Registers the ", false),
                ("chro", true),
                (" command in your shell. It links to this app and updates with it. Agents started by Chro have it already.", false),
            ],
            None,
            "npm install -g @chro-ai/cli",
            |this, on| this.command_capability = on,
            cx,
        );
        div()
            .flex()
            .flex_col()
            .child(skill)
            .child(command)
            .child(
                div().pt(px(6.)).flex().justify_center().text_center().child(footnote(
                    "Only what is switched on is set up when you continue. You can change either later from Agent status in the title bar.",
                    cx,
                )),
            )
    }

    /// `.capcard`: a capability with its switch and, while on, the command to run.
    #[allow(clippy::too_many_arguments)]
    fn capability_card(
        &self,
        id: &'static str,
        glyph: &'static str,
        title: &'static str,
        on: bool,
        description: Vec<(&'static str, bool)>,
        caption: Option<&'static str>,
        command: &'static str,
        set: fn(&mut Self, bool),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let text: String = description.iter().map(|(part, _)| *part).collect();
        let mut highlights = Vec::new();
        let mut at = 0;
        for (part, code) in &description {
            if *code {
                highlights.push((
                    at..at + part.len(),
                    gpui::HighlightStyle {
                        color: Some(p.fg),
                        ..Default::default()
                    },
                ));
            }
            at += part.len();
        }
        let entity = cx.entity().downgrade();
        div()
            .mb(px(10.))
            .p(px(14.))
            .rounded(px(8.))
            .bg(p.bg90)
            .border_1()
            .border_color(p.border)
            .flex()
            .flex_row()
            .items_start()
            .gap(px(12.))
            .child(
                div()
                    .size(px(40.))
                    .flex_none()
                    .rounded(px(8.))
                    .bg(p.bg80)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(glyph, 20., p.t300)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .pt(px(4.))
                                    .text_style(TextStyle::new(15.).weight(500.))
                                    .text_color(p.fg)
                                    .child(title),
                            )
                            .child(
                                fluid_ui::switch::Switch::new(id, on)
                                    .colors(p.primary, p.bg80)
                                    .on_toggle(move |value, _, cx| {
                                        entity
                                            .update(cx, |this, cx| {
                                                set(this, value);
                                                cx.notify();
                                            })
                                            .ok();
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(4.))
                            .text_style(TextStyle::new(12.5).line_height(1.6))
                            .text_color(p.t300)
                            .child(
                                StyledText::new(SharedString::from(text))
                                    .with_highlights(highlights),
                            ),
                    )
                    .when(on, |column| {
                        column.child(
                            div()
                                .pt(px(8.))
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .when_some(caption, |c, caption| {
                                    c.child(
                                        div()
                                            .text_style(TextStyle::new(12.5))
                                            .text_color(p.t300)
                                            .child(caption),
                                    )
                                })
                                .child(command_line(command, self.workspace.downgrade(), cx)),
                        )
                    }),
            )
    }

    fn theme_content(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let tiles: Vec<AnyElement> = [ThemeChoice::Dark, ThemeChoice::Light, ThemeChoice::System]
            .into_iter()
            .map(|choice| self.theme_tile(choice, cx))
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().flex().flex_row().gap(px(10.)).children(tiles))
            .child(div().flex().justify_center().text_center().child(footnote(
                "You can fine-tune every color later in Settings → Appearance.",
                cx,
            )))
    }

    fn theme_tile(&self, choice: ThemeChoice, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let selected = self.theme == choice;
        let label_light = choice == ThemeChoice::Light;
        let preview: AnyElement = match choice {
            ThemeChoice::Dark => theme_preview(false).into_any_element(),
            ThemeChoice::Light => theme_preview(true).into_any_element(),
            // System follows the device: half of each look.
            ThemeChoice::System => div()
                .size_full()
                .flex()
                .flex_row()
                .child(theme_preview(true))
                .child(theme_preview(false))
                .into_any_element(),
        };
        let (label_fg, label_bg): (Hsla, Hsla) = if label_light {
            (rgb(0x17181B).into(), rgb(0xF6F7F9).into())
        } else {
            (p.fg, p.bg)
        };
        div()
            .id(ElementId::Name(format!("theme-{}", choice.label()).into()))
            .flex_1()
            .flex()
            .flex_col()
            .rounded(px(8.))
            .overflow_hidden()
            .border_1()
            .border_color(if selected { p.primary } else { p.border })
            .child(div().h(px(92.)).child(preview))
            .child(
                div()
                    .min_h(px(40.))
                    .px(px(12.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .border_t_1()
                    .border_color(p.border)
                    .bg(label_bg)
                    .text_color(label_fg)
                    .child(
                        div()
                            .flex_1()
                            .text_style(TextStyle::new(13.).weight(500.))
                            .child(choice.label()),
                    )
                    .when(selected, |row| row.child(icon("check", 14., p.primary))),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.set_theme(choice, window, cx)))
            .into_any_element()
    }

    fn workspace_content(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .id("onboarding-open-card")
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(p.bg90)
                    .border_1()
                    .border_color(p.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(14.))
                    .active(|s| s.opacity(0.8))
                    .child(
                        div()
                            .size(px(40.))
                            .flex_none()
                            .rounded(px(8.))
                            .bg(p.bg80)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("folder-open", 20., p.t300)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_style(TextStyle::new(15.).weight(500.)).text_color(p.fg).child("Open a folder"))
                            .child(
                                div()
                                    .text_style(TextStyle::new(12.5).line_height(1.45))
                                    .text_color(p.t300)
                                    .child("Choose an existing folder on this machine. Git repos are detected"),
                            ),
                    )
                    .child(icon("chevron-right", 18., p.t300))
                    .on_click(cx.listener(|this, _, _, cx| this.open_folder_picker(cx))),
            )
            .child(div().flex().justify_center().text_center().child(footnote(
                "Chro creates an isolated worktree per task, so your main branch stays untouched.",
                cx,
            )))
    }
}

/// `.capcmd code`: a command the user copies with a tap.
fn command_line(
    command: &'static str,
    workspace: WeakEntity<Workspace>,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    let mut fill = p.border;
    fill.a = 0.4;
    let mut stroke = p.border;
    stroke.a = 0.8;
    div()
        .id(ElementId::Name(format!("copy-{command}").into()))
        .min_h(px(44.))
        .px(px(8.))
        .py(px(6.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .bg(fill)
        .border_1()
        .border_color(stroke)
        .text_style(TextStyle::new(12.).mono())
        .text_color(p.fg)
        .child(command)
        .on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(command.to_owned()));
            workspace
                .update(cx, |w, cx| w.toast("Copied to clipboard", None, cx))
                .ok();
        })
}

/// A theme tile's sketch of a screen: two text lines and a primary button.
fn theme_preview(light: bool) -> impl IntoElement {
    let (surface, line, accent) = if light {
        (0xFFFFFF, 0xE6E8EC, 0x1B75C2)
    } else {
        (0x1C1D21, 0x2B2D31, 0x4BA3EC)
    };
    div()
        .flex_1()
        .h_full()
        .p(px(12.))
        .bg(rgb(surface))
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .w(gpui::relative(0.6))
                .h(px(8.))
                .rounded(px(4.))
                .bg(rgb(line)),
        )
        .child(
            div()
                .w(gpui::relative(0.4))
                .h(px(8.))
                .rounded(px(4.))
                .bg(rgb(line)),
        )
        .child(div().flex_1())
        .child(
            div()
                .w(gpui::relative(0.8))
                .h(px(20.))
                .rounded(px(4.))
                .bg(rgb(accent)),
        )
}

/// `.onb-card`
fn card(selected: bool, cx: &App) -> gpui::Div {
    let p = cx.palette();
    div()
        .mb(px(8.))
        .px(px(14.))
        .py(px(12.))
        .min_h(px(64.))
        .rounded(px(8.))
        .bg(if selected { p.bg80 } else { p.bg90 })
        .border_1()
        .border_color(if selected { p.primary } else { p.border })
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
}

fn card_text(title: String, detail: String, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_style(TextStyle::new(15.).weight(500.))
                .text_color(p.fg)
                .child(title),
        )
        .child(
            div()
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis()
                .text_style(TextStyle::new(12.5))
                .text_color(p.t300)
                .child(detail),
        )
}

fn radio(on: bool, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    let mut off = p.t300;
    off.a = 0.4;
    div()
        .size(px(18.))
        .flex_none()
        .rounded_full()
        .border_1()
        .border_color(if on { p.primary } else { off })
        .flex()
        .items_center()
        .justify_center()
        .when(on, |r| {
            r.child(div().size(px(9.)).rounded_full().bg(p.primary))
        })
}

fn caption(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .pt(px(4.))
        .pb(px(8.))
        .text_style(TextStyle::new(12.).weight(500.))
        .text_color(cx.palette().t300)
        .child(text.to_uppercase())
}

fn footnote(text: &'static str, cx: &App) -> impl IntoElement {
    div()
        .text_style(TextStyle::new(12.5).line_height(1.6))
        .text_color(cx.palette().t300)
        .child(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_run_in_the_desktop_order() {
        assert_eq!(Step::Agent.next(), Some(Step::Capabilities));
        assert_eq!(Step::Theme.next(), Some(Step::Workspace));
        assert_eq!(Step::Workspace.next(), None);
        assert_eq!(Step::Theme.index(), 2);
    }
}
