//! The composer's sheets: "From" and the checkout as search-and-pick lists, the
//! model pill's Model / Effort / Speed levels, the + button's context sources,
//! and the `@` / `/` picker.
use super::composer::{checkout_icon, ComposerModel};
use crate::bridge::photos::{pick_photos, PHOTO_LIMIT};
use crate::screens::sessions::store::Workspace;
use crate::services::composer::{
    picker_rows, AgentKind, BranchOption, CheckoutMode, ModelOption, SkillSummary, Speed,
};
use crate::services::sessions::{
    ComposerReference, ExecutionLocation, ReferenceKind, SessionSummary,
};
use crate::theme::{Appearance, TextStyle, TextStyled, Theme, ThemeExt};
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::menu::{self, MenuChoice, MenuRow};
use crate::ui::text_input::TextInput;
use crate::ui::{glyphs, icon, sheet_header};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, Context, ElementId, Entity, IntoElement, Task,
    WeakEntity, Window,
};
use std::time::Duration;

fn dismiss(workspace: &WeakEntity<Workspace>, cx: &mut App) {
    if let Some(workspace) = workspace.upgrade() {
        let sheets = workspace.read(cx).shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.dismiss(cx));
    }
}

fn present(workspace: &WeakEntity<Workspace>, view: AnyView, tall: bool, cx: &mut App) {
    if let Some(workspace) = workspace.upgrade() {
        let sheets = workspace.read(cx).shell.sheets.clone();
        sheets.update(cx, |sheets, cx| sheets.present(view, tall, cx));
    }
}

pub(super) fn location_icon(
    location: ExecutionLocation,
    size: f32,
    color: gpui::Hsla,
) -> AnyElement {
    match location {
        ExecutionLocation::Computer => icon("laptop", size, color).into_any_element(),
        ExecutionLocation::Cloud => icon("cloud", size, color).into_any_element(),
        ExecutionLocation::RemoteHost(_) => {
            glyphs::session_icon("server", size, color).into_any_element()
        }
    }
}

pub struct LocationSheet {
    model: Entity<ComposerModel>,
    workspace: WeakEntity<Workspace>,
}

impl LocationSheet {
    pub fn view(
        model: Entity<ComposerModel>,
        workspace: WeakEntity<Workspace>,
        cx: &mut App,
    ) -> AnyView {
        model.update(cx, |model, cx| model.reload_hosts(cx));
        cx.new(|cx| {
            cx.observe(&model, |_, _, cx| cx.notify()).detach();
            Self { model, workspace }
        })
        .into()
    }
}

impl Render for LocationSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let model = self.model.read(cx);
        let options = model.locations();
        let selected = model.selected_location(&options).location;
        let dark = cx.global::<Theme>().appearance == Appearance::Dark;
        let rows = options.into_iter().enumerate().map(|(index, row)| {
            let location = row.location;
            div()
                .id(ElementId::Name(format!("work-in-{location}").into()))
                .min_h(px(52.))
                .px(px(14.))
                .py(px(9.))
                .flex()
                .items_center()
                .gap(px(13.))
                .when(index > 0, |row| row.border_t_1().border_color(p.border))
                .child(location_icon(location, 21., p.t300))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_style(TextStyle::new(16.).weight(500.))
                        .child(row.name),
                )
                .when(location == selected, |row| {
                    row.child(icon("check", 21., p.primary))
                })
                .when(!row.enabled, |row| row.opacity(0.45))
                .when(row.enabled, |row| {
                    row.active(|s| s.bg(p.pressed))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model.update(cx, |m, cx| m.pick_location(location, cx));
                            dismiss(&this.workspace, cx);
                        }))
                })
        });
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .px(px(16.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .text_color(p.fg)
            .child(
                div()
                    .text_center()
                    .text_style(TextStyle::new(17.).weight(600.))
                    .child("Work in"),
            )
            .child(
                div()
                    .id("work-in-options")
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .rounded(px(14.))
                    .bg(if dark { p.bg80 } else { p.bg })
                    .children(rows),
            )
            .child(
                div()
                    .px(px(6.))
                    .text_style(TextStyle::new(13.).line_height(1.46))
                    .text_color(p.t300)
                    .child("Resize, sleep or reset the VM on your Mac."),
            )
    }
}

/// A bare input whose edits re-render the sheet.
fn watched_input<T: 'static>(placeholder: &str, cx: &mut Context<T>) -> Entity<TextInput> {
    let input = TextInput::build(cx, placeholder.to_owned());
    input.update(cx, |input, _| input.set_bare(true));
    cx.observe(&input, |_, _, cx| cx.notify()).detach();
    input
}

/// `PickerRow`: an icon, the label and its muted detail, the current one checked.
fn picker_row(
    id: ElementId,
    glyph: &'static str,
    label: String,
    detail: Option<String>,
    current: bool,
    cx: &App,
) -> MenuRow {
    let p = cx.palette();
    MenuRow::new(id)
        .highlighted(current)
        .child(icon(glyph, 16., p.t300))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_row()
                .gap(px(8.))
                .text_style(TextStyle::new(14.))
                .whitespace_nowrap()
                .child(div().overflow_hidden().text_ellipsis().child(label))
                .when_some(detail, |row, detail| {
                    row.child(div().text_color(p.t300).child(detail))
                }),
        )
        .when(current, |row| row.child(icon("check", 16., p.t300)))
}

/// The search field and the rows that match it.
fn picker_body(
    input: &Entity<TextInput>,
    rows: Vec<AnyElement>,
    empty: &str,
    cx: &App,
) -> impl IntoElement {
    let rows = if rows.is_empty() {
        vec![menu::hint(empty.to_owned(), cx).into_any_element()]
    } else {
        rows
    };
    div()
        .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
        .flex()
        .flex_col()
        .child(
            div()
                .px(px(10.))
                .pt(px(8.))
                .pb(px(6.))
                .child(menu::search_field(input, cx)),
        )
        .child(
            div()
                .id("picker-rows")
                .max_h(px(420.))
                .overflow_y_scroll()
                .child(menu::menu(rows)),
        )
}

/// "From": the branch a worktree starts from.
pub struct BranchSheet {
    model: Entity<ComposerModel>,
    workspace: WeakEntity<Workspace>,
    input: Entity<TextInput>,
}

impl BranchSheet {
    pub fn view(
        model: Entity<ComposerModel>,
        workspace: WeakEntity<Workspace>,
        cx: &mut App,
    ) -> AnyView {
        model.update(cx, |m, cx| m.reload_branches(cx));
        cx.new(|cx| {
            cx.observe(&model, |_, _, cx| cx.notify()).detach();
            Self {
                input: watched_input("Search branches...", cx),
                model,
                workspace,
            }
        })
        .into()
    }
}

impl Render for BranchSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let branches = model.branches.clone();
        let current = model.base_branch.clone();
        let search = self.input.read(cx).content().to_owned();
        let rows = picker_rows(&branches, &search, |b: &BranchOption| b.name.clone())
            .into_iter()
            .enumerate()
            .map(|(index, branch)| {
                let name = branch.name.clone();
                picker_row(
                    ElementId::Name(format!("branch-{index}").into()),
                    "git-branch",
                    branch.name.clone(),
                    branch.is_current.then(|| "current".to_owned()),
                    current.as_deref() == Some(&branch.name),
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let name = name.clone();
                    this.model.update(cx, |m, cx| {
                        m.base_branch = Some(name);
                        cx.notify();
                    });
                    dismiss(&this.workspace, cx);
                }))
                .into_any_element()
            })
            .collect();
        picker_body(&self.input, rows, "No branches found", cx)
    }
}

/// A worktree of its own, or the project's checkout.
pub struct CheckoutSheet {
    model: Entity<ComposerModel>,
    workspace: WeakEntity<Workspace>,
    input: Entity<TextInput>,
}

impl CheckoutSheet {
    pub fn view(
        model: Entity<ComposerModel>,
        workspace: WeakEntity<Workspace>,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| Self {
            input: watched_input("Environment", cx),
            model,
            workspace,
        })
        .into()
    }
}

impl Render for CheckoutSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let use_worktree = self.model.read(cx).use_worktree;
        let search = self.input.read(cx).content().to_owned();
        let rows = picker_rows(&CheckoutMode::ALL, &search, |m| m.label().to_owned())
            .into_iter()
            .map(|mode| {
                let mode = *mode;
                picker_row(
                    ElementId::Name(format!("checkout-{}", mode.label()).into()),
                    checkout_icon(mode),
                    mode.label().to_owned(),
                    None,
                    use_worktree == mode.uses_worktree(),
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.model.update(cx, |m, cx| {
                        m.use_worktree = mode.uses_worktree();
                        cx.notify();
                    });
                    dismiss(&this.workspace, cx);
                }))
                .into_any_element()
            })
            .collect();
        picker_body(&self.input, rows, "No results found", cx)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ModelLevel {
    Root,
    Runtime,
    Model,
    Effort,
    Speed,
}

/// The model pill's sheet: Model, Effort and Speed, each a second level.
pub struct ModelSheet {
    model: Entity<ComposerModel>,
    workspace: WeakEntity<Workspace>,
    level: ModelLevel,
    input: Entity<TextInput>,
}

impl ModelSheet {
    pub fn view(
        model: Entity<ComposerModel>,
        workspace: WeakEntity<Workspace>,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|cx| {
            cx.observe(&model, |_, _, cx| cx.notify()).detach();
            Self {
                input: watched_input("Search models...", cx),
                model,
                workspace,
                level: ModelLevel::Root,
            }
        })
        .into()
    }

    fn back(&self, label: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        menu::back_header(
            label,
            "",
            cx.listener(|this, _, _, cx| {
                this.level = ModelLevel::Root;
                this.input.update(cx, |input, cx| input.set_content("", cx));
                cx.notify();
            }),
            cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx)),
            cx,
        )
    }

    fn open(&mut self, level: ModelLevel, cx: &mut Context<Self>) {
        self.level = level;
        cx.notify();
    }
}

impl Render for ModelSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let model = self.model.read(cx);
        let runtime = model.runtime.clone();
        let efforts = model.efforts();
        let fast = model.supports_fast_speed();
        let models = model.models.clone();
        let runtime_locked = model.locks.runtime_locked;
        match self.level {
            ModelLevel::Root => {
                let mut rows = vec![MenuChoice::new("model-model", "Model")
                    .value(runtime.model.clone().unwrap_or_else(|| "Default".into()))
                    .disclosure()
                    .on_click(cx.listener(|this, _, _, cx| this.open(ModelLevel::Model, cx)))
                    .into_any_element()];
                if !runtime_locked {
                    rows.insert(
                        0,
                        MenuChoice::new("model-runtime", "Runtime")
                            .value(runtime.agent.display_name())
                            .disclosure()
                            .on_click(
                                cx.listener(|this, _, _, cx| this.open(ModelLevel::Runtime, cx)),
                            )
                            .into_any_element(),
                    );
                }
                if !efforts.is_empty() {
                    rows.push(
                        MenuChoice::new("model-effort", "Effort")
                            .value(runtime.effort.map_or("Default", |e| e.label()))
                            .disclosure()
                            .on_click(
                                cx.listener(|this, _, _, cx| this.open(ModelLevel::Effort, cx)),
                            )
                            .into_any_element(),
                    );
                }
                if fast {
                    rows.push(
                        MenuChoice::new("model-speed", "Speed")
                            .value(if runtime.speed == Some(Speed::Fast) {
                                "Fast"
                            } else {
                                "Default"
                            })
                            .disclosure()
                            .on_click(
                                cx.listener(|this, _, _, cx| this.open(ModelLevel::Speed, cx)),
                            )
                            .into_any_element(),
                    );
                }
                let close = cx.listener(|this, _, _, cx| dismiss(&this.workspace, cx));
                // Titled by the pill that opened it.
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(sheet_header(runtime.pill_label(), close, cx))
                    .child(menu::menu(rows))
            }
            ModelLevel::Runtime => {
                let rows = AgentKind::all()
                    .into_iter()
                    .map(|agent| {
                        MenuChoice::new(
                            ElementId::Name(format!("model-runtime-{}", agent.raw()).into()),
                            agent.display_name(),
                        )
                        .checked(agent == runtime.agent)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model
                                .update(cx, |m, cx| m.pick_runtime(agent.clone(), cx));
                            this.open(ModelLevel::Root, cx);
                        }))
                        .into_any_element()
                    })
                    .collect::<Vec<_>>();
                div()
                    .flex()
                    .flex_col()
                    .child(self.back("Runtime", cx))
                    .child(menu::menu(rows))
            }
            ModelLevel::Model => {
                let query = self.input.read(cx).content().to_owned();
                let mut list: Vec<ModelOption> = ModelOption::search(&models, &query)
                    .into_iter()
                    .cloned()
                    .collect();
                let mut rows: Vec<AnyElement> = Vec::new();
                list.sort_by_key(|option| option.agent != runtime.agent);
                rows.push(
                    MenuChoice::new("model-default", "Default")
                        .value(runtime.agent.display_name())
                        .checked(runtime.model.is_none())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.model.update(cx, |m, cx| m.pick_default(cx));
                            dismiss(&this.workspace, cx);
                        }))
                        .into_any_element(),
                );
                if list.is_empty() {
                    rows.push(menu::hint("No models found", cx).into_any_element());
                }
                for (index, option) in list.into_iter().enumerate() {
                    let current = runtime.agent == option.agent
                        && runtime.model.as_deref() == Some(option.label.as_str());
                    let label = option.label.clone();
                    let agent = option.agent.clone();
                    // A session that has run keeps its runtime.
                    let other_runtime = runtime_locked && option.agent != runtime.agent;
                    rows.push(
                        MenuRow::new(ElementId::Name(format!("model-option-{index}").into()))
                            .highlighted(current)
                            .enabled(!other_runtime)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let option = option.clone();
                                this.model.update(cx, |m, cx| m.pick_model(&option, cx));
                                dismiss(&this.workspace, cx);
                            }))
                            .child(glyphs::agent_logo(&agent, 16., p.fg))
                            .child(div().flex_1().text_style(TextStyle::new(14.)).child(label))
                            .when(current, |row| row.child(icon("check", 16., p.t300)))
                            .into_any_element(),
                    );
                }
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(self.back("Model", cx))
                    .child(
                        div()
                            .px(px(10.))
                            .pt(px(4.))
                            .pb(px(6.))
                            .child(menu::search_field(&self.input, cx)),
                    )
                    .child(
                        div()
                            .id("model-rows")
                            .max_h(px(440.))
                            .overflow_y_scroll()
                            .child(menu::menu(rows)),
                    )
            }
            ModelLevel::Effort => {
                let rows: Vec<AnyElement> = efforts
                    .into_iter()
                    .map(|effort| {
                        MenuChoice::new(
                            ElementId::Name(format!("effort-{}", effort.raw()).into()),
                            effort.label(),
                        )
                        .checked(runtime.effort == Some(effort))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model.update(cx, |m, cx| {
                                m.runtime.effort = Some(effort);
                                cx.notify();
                            });
                            dismiss(&this.workspace, cx);
                        }))
                        .into_any_element()
                    })
                    .collect();
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(self.back("Effort", cx))
                    .child(menu::menu(rows))
            }
            ModelLevel::Speed => {
                let speed_row = |id: &'static str,
                                 speed: Option<Speed>,
                                 title: &'static str,
                                 detail: &'static str,
                                 cx: &mut Context<Self>| {
                    let current = runtime.speed == speed;
                    MenuRow::new(id)
                        .highlighted(current)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model.update(cx, |m, cx| {
                                m.runtime.speed = speed;
                                cx.notify();
                            });
                            dismiss(&this.workspace, cx);
                        }))
                        .child(menu::two_line(title, detail, cx))
                        .when(current, |row| row.child(icon("check", 16., p.t300)))
                        .into_any_element()
                };
                let rows = vec![
                    speed_row("speed-standard", None, "Standard", "Default speed", cx),
                    speed_row(
                        "speed-fast",
                        Some(Speed::Fast),
                        "Fast",
                        "Faster output, more usage",
                        cx,
                    ),
                ];
                div()
                    .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
                    .flex()
                    .flex_col()
                    .child(self.back("Speed", cx))
                    .child(menu::menu(rows))
            }
        }
    }
}

/// The + button: photos, then the three context pickers.
pub struct ContextSheet {
    model: Entity<ComposerModel>,
    workspace: WeakEntity<Workspace>,
}

impl ContextSheet {
    pub fn view(
        model: Entity<ComposerModel>,
        workspace: WeakEntity<Workspace>,
        cx: &mut App,
    ) -> AnyView {
        cx.new(|_| Self { model, workspace }).into()
    }

    fn open(&self, level: ContextLevel, window: &mut Window, cx: &mut Context<Self>) {
        let view = ContextPicker::view(
            self.model.clone(),
            self.workspace.clone(),
            level,
            window,
            cx,
        );
        present(&self.workspace, view, true, cx);
    }
}

impl ContextSheet {
    /// The system picker over the app; the sheet closes first. Photos become
    /// pills or uploads by the composer.
    fn add_photos(&self, window: &mut Window, cx: &mut Context<Self>) {
        dismiss(&self.workspace, cx);
        let picked = pick_photos(PHOTO_LIMIT, window, cx);
        let model = self.model.downgrade();
        cx.spawn(async move |_, cx| {
            let photos = picked.await;
            if !photos.is_empty() {
                model.update(cx, |m, cx| m.attach_photos(photos, cx)).ok();
            }
        })
        .detach();
    }
}

impl Render for ContextSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .pt(px(4.))
            .child(menu::menu([
                MenuChoice::new("context-photos", "Add photos")
                    .icon("image")
                    .on_click(cx.listener(|this, _, window, cx| this.add_photos(window, cx)))
                    .into_any_element(),
                menu::separator(cx).into_any_element(),
                MenuChoice::new("context-skills", "Skills")
                    .icon("book-open")
                    .disclosure()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open(ContextLevel::Skills, window, cx)
                    }))
                    .into_any_element(),
                MenuChoice::new("context-files", "Files & Folders")
                    .icon("folder-open")
                    .disclosure()
                    .on_click(
                        cx.listener(|this, _, window, cx| {
                            this.open(ContextLevel::Files, window, cx)
                        }),
                    )
                    .into_any_element(),
                MenuChoice::new("context-sessions", "Sessions")
                    .icon("message-square")
                    .disclosure()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open(ContextLevel::Sessions, window, cx)
                    }))
                    .into_any_element(),
            ]))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextLevel {
    Root,
    Skills,
    Files,
    Sessions,
    Runtime,
}

/// `@` / `/` and the + sheet's pickers: runtime settings, Skills, Files & Folders, Sessions.
pub struct ContextPicker {
    model: Entity<ComposerModel>,
    workspace: WeakEntity<Workspace>,
    level: ContextLevel,
    input: Entity<TextInput>,
    needle: String,
    skills: Vec<SkillSummary>,
    files: Vec<String>,
    /// The host's sessions whose titles match the search (it holds more than the phone).
    found: Vec<SessionSummary>,
    lookup: Option<Task<()>>,
}

impl ContextPicker {
    pub fn view(
        model: Entity<ComposerModel>,
        workspace: WeakEntity<Workspace>,
        level: ContextLevel,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyView {
        let input = menu::search_input("Search", window, cx, true);
        cx.new(|cx| {
            cx.observe(&input, |this: &mut Self, input, cx| {
                let needle = input.read(cx).content().trim().to_lowercase();
                if needle != this.needle {
                    this.needle = needle;
                    this.look_up(true, cx);
                }
                cx.notify();
            })
            .detach();
            cx.observe(&model, |_, _, cx| cx.notify()).detach();
            let mut picker = Self {
                model,
                workspace,
                level,
                input,
                needle: String::new(),
                skills: Vec::new(),
                files: Vec::new(),
                found: Vec::new(),
                lookup: None,
            };
            picker.look_up(false, cx);
            picker
        })
        .into()
    }

    /// The skills (once), the files for the query, and the host's matching sessions.
    fn look_up(&mut self, settle: bool, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let services = model.services().clone();
        let project = model.project_id.clone();
        let needle = self.needle.clone();
        let wants_skills = self.skills.is_empty();
        let workspace = self.workspace.clone();
        self.lookup = Some(cx.spawn(async move |this, cx| {
            if settle {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
            }
            let skills = if wants_skills {
                services.composer.skills(&project).await.unwrap_or_default()
            } else {
                Vec::new()
            };
            let files = services
                .composer
                .files(&project, &needle)
                .await
                .unwrap_or_default();
            let found = if needle.is_empty() {
                Vec::new()
            } else {
                match workspace.update(cx, |w, cx| w.search(needle.clone(), cx)) {
                    Ok(task) => task.await,
                    Err(_) => Vec::new(),
                }
            };
            this.update(cx, |this, cx| {
                if wants_skills {
                    this.skills = skills;
                }
                this.files = files;
                this.found = found;
                cx.notify();
            })
            .ok();
        }));
    }

    fn set_level(&mut self, level: ContextLevel, cx: &mut Context<Self>) {
        self.level = level;
        self.input.update(cx, |input, cx| input.set_content("", cx));
        cx.notify();
    }

    fn pick(&self, reference: ComposerReference, cx: &mut Context<Self>) {
        self.model.update(cx, |m, cx| {
            m.consume_trigger(cx);
            m.attach(reference, cx);
        });
        dismiss(&self.workspace, cx);
    }

    /// Browsing lists the held project sessions; searching lists the host's title matches.
    fn sessions(&self, cx: &App) -> Vec<SessionSummary> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Vec::new();
        };
        let workspace = workspace.read(cx);
        let source = if self.needle.is_empty() {
            workspace.sessions()
        } else {
            self.found.clone()
        };
        source
            .into_iter()
            .filter(|s| !workspace.is_scratch(&s.project_id))
            .filter(|s| {
                self.needle.is_empty()
                    || s.title
                        .clone()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&self.needle)
            })
            .collect()
    }

    fn skill_row(&self, index: usize, skill: &SkillSummary, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let reference = ComposerReference {
            kind: ReferenceKind::Skill,
            label: format!("#{}", skill.name),
            target: skill.name.clone(),
        };
        MenuRow::new(ElementId::Name(format!("skill-{index}").into()))
            .on_click(cx.listener(move |this, _, _, cx| this.pick(reference.clone(), cx)))
            .child(icon("book-open", 15., p.t300))
            .child(menu::two_line(
                skill.name.clone(),
                skill.description.clone(),
                cx,
            ))
            .child(
                div()
                    .text_style(TextStyle::new(11.))
                    .text_color(p.t300)
                    .child(skill.source.clone()),
            )
            .into_any_element()
    }

    fn file_row(&self, index: usize, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = cx.palette().clone();
        let name = path.rsplit('/').next().unwrap_or(path).to_owned();
        let dir = path[..path.len() - name.len()].to_owned();
        let reference = ComposerReference {
            kind: ReferenceKind::File,
            label: format!("@{name}"),
            target: path.to_owned(),
        };
        MenuRow::new(ElementId::Name(format!("file-{index}").into()))
            .on_click(cx.listener(move |this, _, _, cx| this.pick(reference.clone(), cx)))
            .child(icon("file-text", 15., p.t300))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(div().text_color(p.t300).child(dir))
                    .child(name),
            )
            .into_any_element()
    }

    fn session_row(
        &self,
        index: usize,
        session: &SessionSummary,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let title = session.title.clone().unwrap_or_else(|| "Task".into());
        let label = if title.chars().count() > 24 {
            format!("@{}…", title.chars().take(24).collect::<String>())
        } else {
            format!("@{title}")
        };
        let reference = ComposerReference {
            kind: ReferenceKind::Session,
            label,
            target: session.id.clone(),
        };
        MenuRow::new(ElementId::Name(format!("context-session-{index}").into()))
            .on_click(cx.listener(move |this, _, _, cx| this.pick(reference.clone(), cx)))
            .child(icon("message-square", 15., p.t300))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(title),
            )
            .child(
                div()
                    .text_style(TextStyle::new(10.5).mono())
                    .text_color(p.t300)
                    .child(session.short_id.clone()),
            )
            .into_any_element()
    }

    fn category(
        &self,
        level: ContextLevel,
        glyph: &'static str,
        title: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        MenuRow::new(ElementId::Name(format!("category-{title}").into()))
            .on_click(cx.listener(move |this, _, _, cx| this.set_level(level, cx)))
            .child(icon(glyph, 15., p.t300))
            .child(div().flex_1().child(title))
            .child(icon("chevron-right", 15., p.t300))
            .into_any_element()
    }

    fn content(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = cx.palette().clone();
        let needle = self.needle.clone();
        let mut rows: Vec<AnyElement> = Vec::new();
        match self.level {
            ContextLevel::Skills => {
                let list: Vec<SkillSummary> = self
                    .skills
                    .iter()
                    .filter(|s| {
                        needle.is_empty()
                            || s.name.to_lowercase().contains(&needle)
                            || s.description.to_lowercase().contains(&needle)
                    })
                    .cloned()
                    .collect();
                if list.is_empty() {
                    rows.push(
                        menu::hint(
                            if needle.is_empty() {
                                "No skills found"
                            } else {
                                "No matching skills"
                            },
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                for (index, skill) in list.iter().enumerate() {
                    rows.push(self.skill_row(index, skill, cx));
                }
            }
            ContextLevel::Files => {
                let limit = if needle.is_empty() { 5 } else { 50 };
                let list: Vec<String> = self.files.iter().take(limit).cloned().collect();
                if list.is_empty() {
                    rows.push(menu::hint("No results found", cx).into_any_element());
                }
                for (index, path) in list.iter().enumerate() {
                    rows.push(self.file_row(index, path, cx));
                }
            }
            ContextLevel::Sessions => {
                let list = self.sessions(cx);
                if list.is_empty() {
                    rows.push(menu::hint("No sessions found", cx).into_any_element());
                }
                for (index, session) in list.iter().enumerate() {
                    rows.push(self.session_row(index, session, cx));
                }
            }
            ContextLevel::Runtime => {
                let current = self.model.read(cx).runtime.agent.clone();
                for agent in AgentKind::all() {
                    let checked = agent == current;
                    let name = agent.display_name();
                    rows.push(
                        MenuChoice::new(
                            ElementId::Name(format!("runtime-{}", agent.raw()).into()),
                            name,
                        )
                        .checked(checked)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let agent = agent.clone();
                            this.model.update(cx, |m, cx| {
                                m.pick_runtime(agent, cx);
                            });
                            dismiss(&this.workspace, cx);
                        }))
                        .into_any_element(),
                    );
                }
            }
            ContextLevel::Root => {
                let model = self.model.read(cx);
                let runtime = model.runtime.clone();
                let efforts = model.efforts();
                let mut settings: Vec<(&'static str, &'static str, String, ContextLevel)> = vec![
                    (
                        "cpu",
                        "Runtime",
                        runtime.agent.display_name(),
                        ContextLevel::Runtime,
                    ),
                    (
                        "box",
                        "Model",
                        runtime.model.clone().unwrap_or_else(|| "Default".into()),
                        ContextLevel::Root,
                    ),
                ];
                if !efforts.is_empty() {
                    settings.push((
                        "brain",
                        "Reasoning",
                        runtime.effort.map_or("Default", |e| e.label()).to_owned(),
                        ContextLevel::Root,
                    ));
                }
                let settings: Vec<_> = settings
                    .into_iter()
                    .filter(|(_, title, _, _)| {
                        needle.is_empty() || title.to_lowercase().contains(&needle)
                    })
                    .collect();
                let settings_matched = !settings.is_empty();
                for (glyph, title, value, level) in settings {
                    rows.push(
                        MenuRow::new(ElementId::Name(format!("setting-{title}").into()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if level == ContextLevel::Runtime {
                                    this.set_level(level, cx);
                                } else {
                                    let view = ModelSheet::view(
                                        this.model.clone(),
                                        this.workspace.clone(),
                                        cx,
                                    );
                                    present(&this.workspace, view, false, cx);
                                }
                            }))
                            .child(icon(glyph, 15., p.t300))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_row()
                                    .whitespace_nowrap()
                                    .child(
                                        div()
                                            .text_color(p.fg)
                                            .font_weight(gpui::FontWeight(500.))
                                            .child(title),
                                    )
                                    .child(div().text_color(p.t300).child(format!("  {value}"))),
                            )
                            .into_any_element(),
                    );
                }
                if needle.is_empty() {
                    rows.push(self.category(ContextLevel::Skills, "book-open", "Skills", cx));
                    rows.push(self.category(
                        ContextLevel::Files,
                        "folder-open",
                        "Files & Folders",
                        cx,
                    ));
                    rows.push(self.category(
                        ContextLevel::Sessions,
                        "message-square",
                        "Sessions",
                        cx,
                    ));
                } else {
                    let skills: Vec<SkillSummary> = self
                        .skills
                        .iter()
                        .filter(|s| s.name.to_lowercase().contains(&needle))
                        .cloned()
                        .collect();
                    let sessions = self.sessions(cx);
                    let files = self.files.clone();
                    for (index, skill) in skills.iter().enumerate() {
                        rows.push(self.skill_row(index, skill, cx));
                    }
                    for (index, session) in sessions.iter().enumerate() {
                        rows.push(self.session_row(index, session, cx));
                    }
                    for (index, path) in files.iter().enumerate() {
                        rows.push(self.file_row(index, path, cx));
                    }
                    if !settings_matched
                        && skills.is_empty()
                        && files.is_empty()
                        && sessions.is_empty()
                    {
                        rows.push(menu::hint("No results found", cx).into_any_element());
                    }
                }
            }
        }
        rows
    }
}

impl Render for ContextPicker {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let mut rows = Vec::new();
        if self.level != ContextLevel::Root {
            rows.push(
                MenuRow::new("context-back")
                    .on_click(cx.listener(|this, _, _, cx| this.set_level(ContextLevel::Root, cx)))
                    .child(icon("arrow-left", 15., p.t300))
                    .child(div().text_color(p.t300).child("Back"))
                    .into_any_element(),
            );
        }
        rows.extend(self.content(cx));
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .size_full()
            .flex()
            .flex_col()
            .when(self.level != ContextLevel::Runtime, |sheet| {
                sheet.child(
                    div()
                        .px(px(10.))
                        .pt(px(8.))
                        .pb(px(6.))
                        .child(menu::search_field(&self.input, cx)),
                )
            })
            .child(
                div()
                    .id("context-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(menu::menu(rows)),
            )
    }
}
