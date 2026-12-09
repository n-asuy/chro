//! The dock's Source Control panel (SwiftUI app: SourceControl/;
//! source-control-panel.tsx, use-git-status.ts): toolbar, All changes /
//! Uncommitted, branch → target, the change lists, and in a session's
//! worktree the Rebase onto / Merge into buttons. Git failures surface as
//! toasts; a status that cannot be read leaves the panel empty with "No branch".
mod model;

pub use model::{ChangeScope, SourceControlModel};

use crate::screens::dock::{DockContext, Panels};
use crate::screens::files::tool_button;
use crate::services::source_control::change_tree::{self, Mode, Row};
use crate::services::source_control::GitFileStatus;
use crate::shell::{FileLocation, PanelRoute};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::code_palette::CodePalette;
use crate::ui::elevation::hairline_shadow;
use crate::ui::long_press::long_press_target;
use crate::ui::scope_switch::{scope_switch, ScopeOption};
use crate::ui::{icon, sheet_menu, MenuItem};
use fluid_ui::text_input::TextInput;
use gpui::{
    div, prelude::*, px, rgb, AnyView, App, Context, Entity, Hsla, IntoElement, SharedString, Task,
    Window,
};
use std::collections::HashMap;
use std::rc::Rc;

pub struct SourceControlPanel {
    panels: Rc<Panels>,
    context: DockContext,
    model: Option<Entity<SourceControlModel>>,
    message: Option<Entity<TextInput>>,
    /// Pages of each list shown, 300 rows each.
    pages: HashMap<&'static str, usize>,
    _start: Task<()>,
}

impl SourceControlPanel {
    pub fn new(panels: Rc<Panels>, context: DockContext, cx: &mut Context<Self>) -> Self {
        let (calls, project, session) = (
            panels.calls.clone(),
            context.project_id.clone(),
            context.session_id.clone(),
        );
        let start = cx.spawn(async move |this, cx| {
            let scope = calls.scope(&project, session.as_deref()).await;
            this.update(cx, |this, cx| {
                let model = cx.new(|cx| SourceControlModel::new(this.panels.clone(), scope, cx));
                cx.observe(&model, |_, _, cx| cx.notify()).detach();
                this.model = Some(model);
                cx.notify();
            })
            .ok();
        });
        Self {
            panels,
            context,
            model: None,
            message: None,
            pages: HashMap::new(),
            _start: start,
        }
    }

    pub fn model(&self) -> Option<&Entity<SourceControlModel>> {
        self.model.as_ref()
    }

    fn message_input(
        &mut self,
        model: &Entity<SourceControlModel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        if let Some(input) = &self.message {
            return input.clone();
        }
        let input = TextInput::build(cx, "Commit message (Ctrl+Enter to commit)");
        let text = model.read(cx).commit_message.clone();
        input.update(cx, |input, cx| {
            input.set_bare(true);
            input.set_content(text, cx);
        });
        let typed = model.clone();
        cx.observe(&input, move |_, input, cx| {
            let text = input.read(cx).content().to_owned();
            typed.update(cx, |model, _| model.commit_message = text);
        })
        .detach();
        // Focusing a still-default message refreshes its timestamp.
        let focus = input.read(cx).focus_handle();
        let (refreshed, field) = (model.clone(), input.clone());
        cx.on_focus(&focus, window, move |_, _, cx| {
            if let Some(text) = refreshed.update(cx, |model, _| model.refresh_default_message()) {
                field.update(cx, |field, cx| field.set_content(text, cx));
            }
        })
        .detach();
        self.message = Some(input.clone());
        input
    }

    fn open_diff(&self, path: Option<String>, window: &mut Window, cx: &mut App) {
        if let Some(session) = self.context.session_id.clone() {
            self.panels.open(
                PanelRoute::Diff {
                    session_id: session,
                    path,
                },
                window,
                cx,
            );
        }
    }

    fn open_file(&self, path: String, window: &mut Window, cx: &mut App) {
        let session = self
            .model
            .as_ref()
            .and_then(|m| m.read(cx).session_id().map(str::to_owned));
        self.panels.open_file(
            FileLocation {
                project_id: self.context.project_id.clone(),
                session_id: session,
                path,
                line: None,
            },
            window,
            cx,
        );
    }

    fn toolbar(
        &mut self,
        model: &Entity<SourceControlModel>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let m = model.read(cx);
        let idle = !m.is_loading;
        let uncommitted = m.scope == ChangeScope::Uncommitted;
        let (push, pull) = (m.push_count(), m.pull_count());
        let tree = m.view_mode == Mode::Tree;
        let can_view = m.can_view_all_changes() && m.session_id().is_some();
        let can_commit = idle && !m.is_committing && m.can_commit();
        let can_stage = idle && m.changes_count() > 0;
        let can_unstage = idle && m.staged_count() > 0;
        let spinning = m.is_loading;
        let run = |f: fn(&mut SourceControlModel, &mut Context<SourceControlModel>)| {
            let model = model.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| model.update(cx, f)
        };
        let mut bar = div()
            .flex()
            .flex_row()
            .items_center()
            .px(px(6.))
            .h(px(48.))
            .child(tool_button(
                "view-all-changes",
                "file-diff",
                18.,
                can_view,
                cx,
                cx.listener(|this, _, window, cx| this.open_diff(None, window, cx)),
            ));
        if uncommitted {
            bar = bar
                .child(tool_button(
                    "commit",
                    "check",
                    18.,
                    can_commit,
                    cx,
                    run(SourceControlModel::commit),
                ))
                .child(tool_button(
                    "stage-all",
                    "plus",
                    18.,
                    can_stage,
                    cx,
                    run(SourceControlModel::stage_all),
                ))
                .child(tool_button(
                    "unstage-all",
                    "minus",
                    18.,
                    can_unstage,
                    cx,
                    run(SourceControlModel::unstage_all),
                ));
        }
        bar.child(count_button(
            "push",
            "upload",
            push,
            idle,
            cx,
            run(SourceControlModel::push),
        ))
        .child(count_button(
            "pull",
            "download",
            pull,
            idle,
            cx,
            run(SourceControlModel::pull),
        ))
        .child(tool_button(
            "refresh",
            if spinning {
                "loader-circle"
            } else {
                "refresh-cw"
            },
            18.,
            idle,
            cx,
            run(SourceControlModel::reload),
        ))
        .child(div().flex_1())
        .child(tool_button(
            "view-mode",
            if tree { "list-tree" } else { "list" },
            18.,
            true,
            cx,
            run(SourceControlModel::toggle_view_mode),
        ))
    }

    /// `.sc-branch`: the branch, and in All changes the base it compares with.
    fn branch_line(&self, model: &model::GitView, cx: &App) -> impl IntoElement {
        let p = cx.palette();
        let base = (model.scope == ChangeScope::All)
            .then(|| model.base_ref())
            .flatten();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .py(px(10.))
            .text_style(TextStyle::new(15.))
            .child(icon("git-branch", 15., p.t300))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(p.t200)
                    .child(
                        model
                            .status
                            .as_ref()
                            .and_then(|s| s.current_branch.clone())
                            .unwrap_or_else(|| "No branch".into()),
                    ),
            )
            .when_some(base, |line, base| {
                line.child(div().flex_none().text_color(p.t300).child("→"))
                    .child(
                        div()
                            .flex_none()
                            .text_color(p.t200)
                            .whitespace_nowrap()
                            .child(base),
                    )
            })
    }

    fn lists(
        &mut self,
        model: &Entity<SourceControlModel>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let m = model.read(cx).clone_view();
        let mut column = div().flex().flex_col().px(px(8.));
        match m.scope {
            ChangeScope::All => {
                let collapsed = m.collapsed_sections.contains("changes");
                column = column.child(section_header(
                    model,
                    "changes",
                    "Changes",
                    m.changes.len(),
                    collapsed,
                    vec![],
                    cx,
                ));
                if !collapsed {
                    let entries: Vec<Entry> = m
                        .changes
                        .iter()
                        .map(|c| Entry {
                            path: c.path().to_owned(),
                            status: GitFileStatus::from(&c.diff.change),
                            untracked: false,
                        })
                        .collect();
                    column = column.children(self.rows(model, "all", entries, false, cx));
                    if m.changes.is_empty() {
                        if let Some(base) = m.base_ref() {
                            column = column.child(
                                div()
                                    .w_full()
                                    .flex()
                                    .justify_center()
                                    .py(px(16.))
                                    .px(px(8.))
                                    .text_style(TextStyle::new(13.))
                                    .text_color(cx.palette().t300)
                                    .child(format!("Up to date with {base}")),
                            );
                        }
                    }
                }
            }
            ChangeScope::Uncommitted => {
                let staged = m
                    .status
                    .as_ref()
                    .map(|s| s.staged.clone())
                    .unwrap_or_default();
                let collapsed = m.collapsed_sections.contains("staged");
                let mut actions = Vec::new();
                if !staged.is_empty() {
                    let model = model.clone();
                    actions.push(section_action(
                        "unstage-all-section",
                        "minus",
                        cx,
                        move |cx| model.update(cx, SourceControlModel::unstage_all),
                    ));
                }
                column = column.child(section_header(
                    model,
                    "staged",
                    "Staged Changes",
                    staged.len(),
                    collapsed,
                    actions,
                    cx,
                ));
                if !collapsed {
                    let entries = staged
                        .iter()
                        .map(|e| Entry {
                            path: e.path.clone(),
                            status: e.status,
                            untracked: false,
                        })
                        .collect();
                    column = column.children(self.rows(model, "staged", entries, true, cx));
                }
                let collapsed = m.collapsed_sections.contains("changes");
                let mut actions = Vec::new();
                if m.changes_count() > 0 {
                    let discard = model.clone();
                    actions.push(section_action("discard-all", "undo-2", cx, move |cx| {
                        discard.update(cx, SourceControlModel::discard_all)
                    }));
                    let stage = model.clone();
                    actions.push(section_action("stage-all-section", "plus", cx, move |cx| {
                        stage.update(cx, SourceControlModel::stage_all)
                    }));
                }
                column = column.child(section_header(
                    model,
                    "changes",
                    "Changes",
                    m.changes_count(),
                    collapsed,
                    actions,
                    cx,
                ));
                if !collapsed {
                    let status = m.status.clone().unwrap_or_default();
                    let entries = status
                        .modified
                        .iter()
                        .map(|e| Entry {
                            path: e.path.clone(),
                            status: e.status,
                            untracked: false,
                        })
                        .chain(status.untracked.iter().map(|path| Entry {
                            path: path.clone(),
                            status: GitFileStatus::Added,
                            untracked: true,
                        }))
                        .collect();
                    column = column.children(self.rows(model, "changes", entries, false, cx));
                }
            }
        }
        column
    }

    /// The change list in list or tree form (change-file-list.tsx), paged 300 at a time.
    fn rows(
        &mut self,
        model: &Entity<SourceControlModel>,
        list: &'static str,
        entries: Vec<Entry>,
        is_staged: bool,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let p = cx.palette().clone();
        let pages = *self.pages.get(list).unwrap_or(&1);
        let visible = change_tree::visible_count(entries.len(), pages);
        let shown = &entries[..visible];
        let by_path: HashMap<&str, &Entry> = shown.iter().map(|e| (e.path.as_str(), e)).collect();
        let m = model.read(cx);
        let paths: Vec<String> = shown.iter().map(|e| e.path.clone()).collect();
        let rows = change_tree::rows(&paths, m.view_mode, &m.collapsed_folders);
        let mut elements = Vec::new();
        for row in rows {
            match row {
                Row::Directory {
                    key,
                    name,
                    depth,
                    is_collapsed,
                } => {
                    let model = model.clone();
                    elements.push(
                        div()
                            .id(SharedString::from(format!("{list}-dir:{key}")))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .pl(px(8. + depth as f32 * 12.))
                            .pr(px(8.))
                            .min_h(px(44.))
                            .rounded(px(4.))
                            .text_style(TextStyle::new(15.))
                            .text_color(p.t200)
                            .active(|s| s.bg(p.bg80))
                            .child(icon(
                                if is_collapsed {
                                    "chevron-right"
                                } else {
                                    "chevron-down"
                                },
                                15.,
                                p.t300,
                            ))
                            .child(icon("folder", 15., p.t300))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(name),
                            )
                            .on_click(move |_, _, cx| {
                                let key = key.clone();
                                model.update(cx, |model, cx| {
                                    if !model.collapsed_folders.remove(&key) {
                                        model.collapsed_folders.insert(key);
                                    }
                                    cx.notify();
                                })
                            })
                            .into_any_element(),
                    );
                }
                Row::File { path, depth } => {
                    if let Some(entry) = by_path.get(path.as_str()) {
                        elements.push(
                            self.change_row(model, list, entry, is_staged, depth, cx)
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        if let Some(more) = change_tree::more_label(entries.len(), visible) {
            elements.push(
                div()
                    .id(SharedString::from(format!("{list}-more")))
                    .w_full()
                    .min_h(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .text_style(TextStyle::new(12.))
                    .text_color(p.t300)
                    .active(|s| s.bg(p.bg80))
                    .child(more)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        *this.pages.entry(list).or_insert(1) += 1;
                        cx.notify();
                    }))
                    .into_any_element(),
            );
        }
        elements
    }

    /// `.frow`: one changed file. The desktop's hover actions are the row's long-press menu.
    fn change_row(
        &mut self,
        model: &Entity<SourceControlModel>,
        list: &str,
        entry: &Entry,
        is_staged: bool,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let code = CodePalette::current(cx);
        let (additions, deletions) = model.read(cx).counts(&entry.path);
        let (letter, color) = status_letter(entry.status, entry.untracked, &code, cx);
        let path = entry.path.clone();
        let menu_entry = entry.clone();
        let this = cx.entity().downgrade();
        let model_for_menu = model.clone();
        div()
            .id(SharedString::from(format!("{list}:{path}")))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .pl(px(8. + depth as f32 * 12.))
            .pr(px(8.))
            .min_h(px(44.))
            .rounded(px(4.))
            .text_style(TextStyle::new(15.))
            .active(|s| s.bg(p.bg80))
            .child(status_glyph(entry.status, entry.untracked, &code, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(p.fg)
                    .child(change_tree::file_name(&path)),
            )
            .when(additions > 0, |row| {
                row.child(
                    div()
                        .text_style(TextStyle::new(12.).weight(500.))
                        .text_color(code.addition_text)
                        .child(format!("+{additions}")),
                )
            })
            .when(deletions > 0, |row| {
                row.child(
                    div()
                        .text_style(TextStyle::new(12.).weight(500.))
                        .text_color(code.deletion_text)
                        .child(format!("-{deletions}")),
                )
            })
            .child(
                div()
                    .w(px(18.))
                    .flex()
                    .justify_center()
                    .text_style(TextStyle::new(13.).weight(500.))
                    .text_color(color)
                    .child(letter),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                // A run's change opens its diff; the main checkout's rows open the file.
                if this.context.session_id.is_some()
                    && this
                        .model
                        .as_ref()
                        .is_some_and(|m| m.read(cx).session_id().is_some())
                {
                    this.open_diff(Some(path.clone()), window, cx);
                } else {
                    this.open_file(path.clone(), window, cx);
                }
            }))
            .child(long_press_target(move |_, cx| {
                this.update(cx, |this, cx| {
                    this.row_menu(&model_for_menu, &menu_entry, is_staged, cx)
                })
                .ok();
            }))
    }

    /// A row's menu: open the file, and in Uncommitted stage, unstage or discard it.
    fn row_menu(
        &mut self,
        model: &Entity<SourceControlModel>,
        entry: &Entry,
        is_staged: bool,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.entity().downgrade();
        let view: AnyView = cx
            .new(|_| RowMenu {
                panel,
                model: model.clone(),
                entry: entry.clone(),
                is_staged,
            })
            .into();
        self.panels.present(view, false, cx);
    }

    /// `.sc-int`: the blocked notice and the Rebase onto / Merge into buttons.
    fn integration(
        &self,
        model: &Entity<SourceControlModel>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let code = CodePalette::current(cx);
        let m = model.read(cx);
        let state = m.integration();
        let (rebasing, merging) = (m.is_rebasing, m.is_merging);
        let mut amber = p.amber;
        amber.a = 0.1;
        let rebase_model = model.clone();
        let merge_model = model.clone();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(14.))
            .pt(px(10.))
            .when_some(state.blocked_notice(), |column, notice| {
                column.child(
                    div()
                        .w_full()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .bg(amber)
                        .text_style(TextStyle::new(13.).line_height(1.4))
                        .text_color(code.amber700)
                        .child(notice),
                )
            })
            .child(integration_button(
                "rebase",
                state.rebase_label(),
                state.rebase_badge(),
                false,
                state.can_rebase(),
                rebasing,
                cx,
                move |cx| rebase_model.update(cx, SourceControlModel::rebase),
            ))
            .child(integration_button(
                "merge",
                state.merge_label(),
                state.merge_badge(),
                true,
                state.can_merge(),
                merging,
                cx,
                move |cx| merge_model.update(cx, SourceControlModel::merge),
            ))
    }
}

impl Render for SourceControlPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(model) = self.model.clone() else {
            return div().size_full();
        };
        let p = cx.palette().clone();
        let scope = model.read(cx).scope;
        let is_run = model.read(cx).checkout.is_run();
        let selector = {
            let model = model.clone();
            scope_switch(
                "change-scope",
                scope,
                vec![
                    ScopeOption {
                        value: ChangeScope::All,
                        title: "All changes".into(),
                    },
                    ScopeOption {
                        value: ChangeScope::Uncommitted,
                        title: "Uncommitted".into(),
                    },
                ],
                move |value, _, cx| model.update(cx, |m, cx| m.set_scope(value, cx)),
                cx,
            )
        };
        let toolbar = self.toolbar(&model, cx);
        let branch = self.branch_line(&model.read(cx).clone_view(), cx);
        let message = (scope == ChangeScope::Uncommitted).then(|| {
            let input = self.message_input(&model, window, cx);
            div()
                .px(px(14.))
                .py(px(8.))
                .min_h(px(60.))
                .bg(p.bg80)
                .text_style(TextStyle::new(15.))
                .text_color(p.fg)
                .child(input)
        });
        let lists = self.lists(&model, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .px(px(14.))
                    .pt(px(2.))
                    .child(selector),
            )
            .child(branch)
            .children(message)
            .child(
                div()
                    .id("source-control-lists")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(lists),
            )
            .when(is_run, |panel| panel.child(self.integration(&model, cx)))
    }
}

/// A row of one of the lists.
#[derive(Clone, Debug)]
struct Entry {
    path: String,
    status: GitFileStatus,
    untracked: bool,
}

/// `.csec`: a collapsible section title with its count and actions.
fn section_header(
    model: &Entity<SourceControlModel>,
    key: &'static str,
    title: &str,
    count: usize,
    collapsed: bool,
    actions: Vec<gpui::AnyElement>,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    let model = model.clone();
    div()
        .flex()
        .flex_row()
        .items_center()
        .child(
            div()
                .id(SharedString::from(format!("section-{key}")))
                .flex_1()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .h(px(44.))
                .rounded(px(4.))
                .text_style(TextStyle::new(13.).weight(500.))
                .text_color(p.t200)
                .active(|s| s.bg(p.pressed))
                .child(icon(
                    if collapsed {
                        "chevron-right"
                    } else {
                        "chevron-down"
                    },
                    15.,
                    p.t200,
                ))
                .child(format!("{title} ({count})"))
                .on_click(move |_, _, cx| {
                    model.update(cx, |m, cx| {
                        if !m.collapsed_sections.remove(key) {
                            m.collapsed_sections.insert(key.to_owned());
                        }
                        cx.notify();
                    })
                }),
        )
        .children(actions)
}

fn section_action(
    id: &'static str,
    name: &'static str,
    cx: &App,
    action: impl Fn(&mut App) + 'static,
) -> gpui::AnyElement {
    let p = cx.palette();
    div()
        .id(id)
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .active(|s| s.bg(p.pressed))
        .child(icon(name, 15., p.t200))
        .on_click(move |_, _, cx| action(cx))
        .into_any_element()
}

/// `.ib` with a count, as the toolbar draws Push and Pull.
fn count_button(
    id: &'static str,
    name: &'static str,
    count: usize,
    enabled: bool,
    cx: &App,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .id(id)
        .min_w(px(44.))
        .h(px(44.))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(3.))
        .rounded(px(6.))
        .when(!enabled, |b| b.opacity(0.4))
        .when(enabled, |b| {
            b.active(|s| s.bg(p.pressed)).on_click(on_click)
        })
        .child(icon(name, 18., p.t300))
        .child(
            div()
                .text_style(TextStyle::new(11.))
                .text_color(p.t300)
                .child(count.to_string()),
        )
}

/// `.intb`: Rebase onto (outlined) and Merge into (primary), with a count badge.
#[allow(clippy::too_many_arguments)]
fn integration_button(
    id: &'static str,
    title: String,
    badge: Option<String>,
    is_merge: bool,
    enabled: bool,
    busy: bool,
    cx: &App,
    action: impl Fn(&mut App) + 'static,
) -> impl IntoElement {
    let p = cx.palette();
    // Busy keeps the enabled colours (the button shows its own progress).
    let active = enabled || busy;
    let foreground = if !active {
        p.disabled_foreground
    } else if is_merge {
        p.primary_foreground
    } else {
        p.fg
    };
    let mut badge_fill = p.primary_foreground;
    badge_fill.a = 0.2;
    div()
        .id(id)
        .w_full()
        .min_h(px(44.))
        .px(px(12.))
        .py(px(8.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .rounded(px(6.))
        .text_color(foreground)
        .map(|b| {
            if is_merge {
                b.bg(if active { p.primary } else { p.disabled_fill })
            } else {
                b.bg(p.bg80)
                    .border_1()
                    .border_color(p.border)
                    .shadow(hairline_shadow(cx))
            }
        })
        .child(
            div()
                .flex_1()
                .text_style(TextStyle::new(14.).weight(if is_merge { 500. } else { 400. }))
                .child(title),
        )
        .when_some(badge, |b, badge| {
            b.child(
                div()
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(if is_merge && active {
                        badge_fill
                    } else {
                        p.bg80
                    })
                    .text_style(TextStyle::new(11.))
                    .text_color(if is_merge && active {
                        p.primary_foreground
                    } else {
                        p.t300
                    })
                    .child(badge),
            )
        })
        .when(enabled, |b| b.on_click(move |_, _, cx| action(cx)))
}

const GREEN: u32 = 0x22C55E;
const YELLOW: u32 = 0xEAB308;
const BLUE: u32 = 0x3B82F6;

/// getStatusLabel, `U` for untracked.
fn status_letter(
    status: GitFileStatus,
    untracked: bool,
    code: &CodePalette,
    cx: &App,
) -> (&'static str, Hsla) {
    let t300 = cx.palette().t300;
    if untracked {
        return ("U", rgb(GREEN).into());
    }
    match status {
        GitFileStatus::Added => ("A", rgb(GREEN).into()),
        GitFileStatus::Deleted => ("D", code.red500),
        GitFileStatus::Modified => ("M", rgb(YELLOW).into()),
        GitFileStatus::Renamed => ("R", rgb(BLUE).into()),
        GitFileStatus::Copied => ("C", t300),
        GitFileStatus::TypeChange => ("T", t300),
    }
}

/// The status icon of a changed file (getStatusIcon).
fn status_glyph(
    status: GitFileStatus,
    untracked: bool,
    code: &CodePalette,
    cx: &App,
) -> impl IntoElement {
    let t300 = cx.palette().t300;
    let (name, color): (&'static str, Hsla) = if untracked {
        ("file-plus", rgb(GREEN).into())
    } else {
        match status {
            GitFileStatus::Added => ("file-plus", rgb(GREEN).into()),
            GitFileStatus::Deleted => ("file-x", code.red500),
            GitFileStatus::Modified => ("file-pen", rgb(YELLOW).into()),
            GitFileStatus::Renamed => ("file", rgb(BLUE).into()),
            GitFileStatus::Copied | GitFileStatus::TypeChange => ("file", t300),
        }
    };
    icon(name, 18., color)
}

/// A changed file's menu (the SwiftUI app's context menu).
struct RowMenu {
    panel: gpui::WeakEntity<SourceControlPanel>,
    model: Entity<SourceControlModel>,
    entry: Entry,
    is_staged: bool,
}

impl Render for RowMenu {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(panel) = self.panel.upgrade() else {
            return div();
        };
        let (panels, context) = {
            let panel = panel.read(cx);
            (panel.panels.clone(), panel.context.clone())
        };
        let back_to_dock = {
            let (panels, context) = (panels.clone(), context.clone());
            move |cx: &mut App| crate::screens::dock::present(&panels, context.clone(), cx)
        };
        let path = self.entry.path.clone();
        let mut items = Vec::new();
        if self.entry.status != GitFileStatus::Deleted {
            let (panel, path) = (panel.downgrade(), path.clone());
            items.push(
                MenuItem::new("open-file", "Open file")
                    .icon("external-link")
                    .on_click(move |_, window, cx| {
                        panel
                            .update(cx, |panel, cx| panel.open_file(path.clone(), window, cx))
                            .ok();
                    })
                    .into_any_element(),
            );
        }
        if self.model.read(cx).scope == ChangeScope::Uncommitted {
            let verb = |id: &'static str,
                        title: &'static str,
                        glyph: &'static str,
                        run: fn(
                &mut SourceControlModel,
                Vec<String>,
                &mut Context<SourceControlModel>,
            )| {
                let (model, path, back) = (self.model.clone(), path.clone(), back_to_dock.clone());
                MenuItem::new(id, title)
                    .icon(glyph)
                    .on_click(move |_, _, cx| {
                        let paths = vec![path.clone()];
                        model.update(cx, |m, cx| run(m, paths, cx));
                        back(cx);
                    })
            };
            if self.is_staged {
                items.push(
                    verb(
                        "unstage-file",
                        "Unstage file",
                        "minus",
                        SourceControlModel::unstage,
                    )
                    .into_any_element(),
                );
            } else {
                if !self.entry.untracked {
                    items.push(
                        verb(
                            "discard-file",
                            "Discard changes",
                            "undo-2",
                            SourceControlModel::discard,
                        )
                        .destructive()
                        .into_any_element(),
                    );
                }
                items.push(
                    verb(
                        "stage-file",
                        "Stage file",
                        "plus",
                        SourceControlModel::stage,
                    )
                    .into_any_element(),
                );
            }
        }
        let done = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| back_to_dock(cx);
        div()
            .flex()
            .flex_col()
            .child(crate::ui::sheet_bar::sheet_bar(
                self.entry.path.clone(),
                None,
                "Done",
                done,
                cx,
            ))
            .child(sheet_menu(items))
    }
}
