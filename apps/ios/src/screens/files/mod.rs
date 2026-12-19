//! The dock's Files panel (file-tree-panel.tsx, file-tree.tsx). A session with
//! a worktree shows that worktree read-only, as Changed or All files; otherwise
//! the project's main checkout with New file and New folder.
mod menu;
mod search;

pub use menu::{create_entry, NewFileSheet, TreeMenuSheet};
pub use search::SearchPanel;

use crate::screens::dock::{sheet_hint, DockContext, DockPanel, Panels, PendingDelete, TreeView};
use crate::services::checkout::CheckoutScope;
use crate::services::files::{naming, FileTree, FileTreeEntry, TreeRow};
use crate::shell::{FileLocation, PanelRoute};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::long_press::long_press_target;
use crate::ui::scope_switch::{scope_switch, ScopeOption};
use crate::ui::text_input::TextInput;
use crate::ui::{icon, BigButton};
use gpui::{
    div, prelude::*, px, AnyView, App, ClickEvent, Context, Entity, IntoElement, ScrollHandle,
    SharedString, Task, Window,
};
use std::collections::HashSet;
use std::rc::Rc;

/// `.tnode` indent: `18 + (depth - 1) * 16`, the root row 4.
fn indent(depth: usize) -> f32 {
    if depth == 0 {
        4.
    } else {
        18. + (depth as f32 - 1.) * 16.
    }
}

/// A 44pt toolbar glyph in tertiary text.
pub(crate) fn tool_button(
    id: impl Into<gpui::ElementId>,
    name: &'static str,
    size: f32,
    enabled: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .id(id)
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .when(!enabled, |b| b.opacity(0.4))
        .when(enabled, |b| {
            b.active(|s| s.bg(p.pressed)).on_click(on_click)
        })
        .child(icon(name, size, p.t300))
}

pub struct FilesPanel {
    panels: Rc<Panels>,
    context: DockContext,
    scope: Option<CheckoutScope>,
    root_name: String,
    entries: Vec<FileTreeEntry>,
    changed: Vec<String>,
    /// `context.reveal_path` until its row has been scrolled into view.
    pending_reveal: Option<String>,
    rename_input: Option<(String, Entity<TextInput>)>,
    scroll: ScrollHandle,
    watch: Option<Task<()>>,
}

impl FilesPanel {
    pub fn new(panels: Rc<Panels>, context: DockContext, cx: &mut Context<Self>) -> Self {
        cx.observe(&panels.memory, |_, _, cx| cx.notify()).detach();
        let mut panel = Self {
            panels,
            context,
            scope: None,
            root_name: String::new(),
            entries: Vec::new(),
            changed: Vec::new(),
            pending_reveal: None,
            rename_input: None,
            scroll: ScrollHandle::new(),
            watch: None,
        };
        panel.start(cx);
        panel
    }

    /// Resolves the checkout, opens the tree down to the revealed path, then
    /// loads and reloads whenever the checkout changes on disk.
    fn start(&mut self, cx: &mut Context<Self>) {
        let (panels, context) = (self.panels.clone(), self.context.clone());
        self.watch = Some(cx.spawn(async move |this, cx| {
            let scope = panels
                .calls
                .scope(&context.project_id, context.session_id.as_deref())
                .await;
            let name = panels
                .files
                .project_name(&context.project_id)
                .await
                .unwrap_or_default();
            let Ok(mut changes) = this.update(cx, |this, cx| {
                this.scope = Some(scope.clone());
                this.root_name = name;
                this.reveal(cx);
                cx.notify();
                panels.files.changes(scope.clone())
            }) else {
                return;
            };
            while changes.recv().await.is_some() {
                match this.update(cx, |this, cx| this.load(cx)) {
                    Ok(load) => load.await,
                    Err(_) => return,
                }
            }
        }));
    }

    fn is_run(&self) -> bool {
        self.scope.as_ref().is_some_and(CheckoutScope::is_run)
    }

    fn load(&mut self, cx: &mut Context<Self>) -> Task<()> {
        let Some(scope) = self.scope.clone() else {
            return Task::ready(());
        };
        let panels = self.panels.clone();
        cx.spawn(async move |this, cx| {
            let entries = panels.files.entries(&scope).await.unwrap_or_default();
            let changed = match scope.session_id() {
                Some(session) => panels
                    .files
                    .changed_paths(session)
                    .await
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            this.update(cx, |this, cx| {
                this.entries = entries;
                this.changed = changed;
                this.scroll_to_pending(cx);
                cx.notify();
            })
            .ok();
        })
    }

    /// Opens the tree down to `context.reveal_path` and selects it (a skill's
    /// folder); the all-files view shows it in a session's worktree.
    fn reveal(&mut self, cx: &mut Context<Self>) {
        let (Some(path), Some(scope)) = (self.context.reveal_path.clone(), self.scope.clone())
        else {
            return;
        };
        if path.is_empty() {
            return;
        }
        let run = scope.is_run();
        self.panels.memory.update(cx, |memory, _| {
            if run {
                memory.tree_view = TreeView::All;
            }
            memory.reveal(&path, &scope, false);
            memory.select(Some(path.clone()), &scope);
        });
        self.pending_reveal = Some(path);
    }

    fn scroll_to_pending(&mut self, cx: &App) {
        // Rows are drawn after this; the handle reads the new layout on the next frame.
        let target = self
            .rename_input
            .as_ref()
            .map(|(path, _)| path.clone())
            .or_else(|| self.pending_reveal.clone());
        let Some(target) = target else { return };
        if let Some(index) = self.rows(cx).iter().position(|r| r.entry.path == target) {
            // The root row comes first.
            self.scroll.scroll_to_item(index + 1);
            if self.pending_reveal.as_deref() == Some(target.as_str()) {
                self.pending_reveal = None;
            }
        }
    }

    fn shows_changed(&self, cx: &App) -> bool {
        self.is_run() && self.panels.memory.read(cx).tree_view == TreeView::Changed
    }

    fn rows(&self, cx: &App) -> Vec<TreeRow> {
        let Some(scope) = &self.scope else {
            return Vec::new();
        };
        if self.shows_changed(cx) {
            return FileTree::changed(&self.changed).rows(|_| true);
        }
        let memory = self.panels.memory.read(cx);
        if !memory.is_expanded("", scope) {
            return Vec::new();
        }
        let expanded = memory.expanded(scope);
        FileTree::new(self.entries.clone()).rows(|p| expanded.contains(p))
    }

    fn tap(
        &mut self,
        row: &TreeRow,
        expands_all: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.scope.clone() else {
            return;
        };
        if row.entry.is_directory {
            if !expands_all {
                self.panels
                    .memory
                    .update(cx, |memory, _| memory.toggle(&row.entry.path, &scope));
            }
            return;
        }
        let path = row.entry.path.clone();
        self.panels
            .memory
            .update(cx, |memory, _| memory.select(Some(path.clone()), &scope));
        self.panels.open_file(
            FileLocation {
                project_id: self.context.project_id.clone(),
                session_id: self.context.session_id.clone(),
                path,
                line: None,
            },
            window,
            cx,
        );
    }

    fn open_menu(&mut self, path: String, is_directory: bool, cx: &mut Context<Self>) {
        let Some(scope) = self.scope.clone() else {
            return;
        };
        if self.panels.memory.read(cx).renaming.is_some() {
            return;
        }
        if !path.is_empty() {
            self.panels
                .memory
                .update(cx, |memory, _| memory.select(Some(path.clone()), &scope));
        }
        let sheet = TreeMenuSheet::new(
            self.panels.clone(),
            self.context.clone(),
            scope,
            path,
            is_directory,
            self.root_name.clone(),
            self.entries.clone(),
        );
        let view: AnyView = cx.new(|_| sheet).into();
        self.panels.present(view, false, cx);
    }

    fn create_folder_at_selection(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = self.scope.clone() else {
            return;
        };
        let selected = self
            .panels
            .memory
            .read(cx)
            .selected(&scope)
            .map(str::to_owned);
        let directory = selected
            .filter(|path| {
                self.entries
                    .iter()
                    .any(|e| e.path == *path && e.is_directory)
            })
            .unwrap_or_default();
        let (panels, project, entries) = (
            self.panels.clone(),
            self.context.project_id.clone(),
            self.entries.clone(),
        );
        cx.spawn(async move |this, cx| {
            create_entry(
                &panels,
                crate::services::files::NewEntryKind::Folder,
                &directory,
                &project,
                &entries,
                cx,
            )
            .await;
            if let Ok(task) = this.update(cx, |this, cx| this.load(cx)) {
                task.await;
            }
        })
        .detach();
    }

    /// The inline rename's field, made when a rename starts.
    fn rename_field(
        &mut self,
        path: &str,
        is_directory: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<TextInput> {
        if let Some((current, input)) = &self.rename_input {
            if current == path {
                return input.clone();
            }
        }
        let name = crate::services::files::file_name(path).to_owned();
        let input = TextInput::build(cx, "");
        let this = cx.entity().downgrade();
        let entry = FileTreeEntry::new(path, is_directory);
        input.update(cx, |input, cx| {
            input.set_bare(true);
            input.set_content(name, cx);
            let (this, entry) = (this.clone(), entry.clone());
            input.set_on_submit(move |typed, _, cx| {
                let typed = typed.to_owned();
                this.update(cx, |this, cx| this.commit_rename(&entry, &typed, cx))
                    .ok();
            });
        });
        let focus = input.read(cx).focus_handle();
        window.focus(&focus, cx);
        window.request_virtual_keyboard();
        // Leaving the field commits too.
        let blur_entry = entry;
        cx.on_blur(&focus, window, move |this, _, cx| {
            let typed = this
                .rename_input
                .as_ref()
                .map(|(_, input)| input.read(cx).content().to_owned());
            if let Some(typed) = typed {
                this.commit_rename(&blur_entry, &typed, cx);
            }
        })
        .detach();
        self.rename_input = Some((path.to_owned(), input.clone()));
        input
    }

    fn commit_rename(&mut self, entry: &FileTreeEntry, typed: &str, cx: &mut Context<Self>) {
        let renaming = self.panels.memory.read(cx).renaming.clone();
        let Some((scope, path)) = renaming else {
            return;
        };
        if path != entry.path {
            return;
        }
        self.panels
            .memory
            .update(cx, |memory, _| memory.renaming = None);
        self.rename_input = None;
        let existing: HashSet<String> = self.entries.iter().map(|e| e.path.clone()).collect();
        let Some(target) = naming::rename_target(&entry.path, typed, &existing) else {
            cx.notify();
            return;
        };
        let (panels, project, from) = (
            self.panels.clone(),
            self.context.project_id.clone(),
            entry.path.clone(),
        );
        cx.spawn(async move |this, cx| {
            match panels.files.rename(&project, &from, &target).await {
                Ok(()) => {
                    cx.update(|cx| {
                        panels
                            .memory
                            .update(cx, |memory, _| memory.relocate(&from, &target, &scope))
                    });
                }
                Err(error) => {
                    cx.update(|cx| panels.toast(error.message, cx));
                }
            }
            if let Ok(task) = this.update(cx, |this, cx| this.load(cx)) {
                task.await;
            }
        })
        .detach();
    }

    fn toolbar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let scope = self.scope.clone();
        let collapse = {
            let memory = self.panels.memory.clone();
            let scope = scope.clone();
            tool_button(
                "collapse-all",
                "minimize-2",
                18.,
                true,
                cx,
                move |_, _, cx| {
                    if let Some(scope) = &scope {
                        memory.update(cx, |memory, cx| {
                            memory.collapse_all(scope);
                            cx.notify();
                        });
                    }
                },
            )
        };
        let bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .h(px(48.))
            .child(collapse);
        if self.is_run() {
            let memory = self.panels.memory.clone();
            let view = memory.read(cx).tree_view;
            let toggle = scope_switch(
                "tree-view",
                view,
                vec![
                    ScopeOption {
                        value: TreeView::Changed,
                        title: "Changed".into(),
                    },
                    ScopeOption {
                        value: TreeView::All,
                        title: "All files".into(),
                    },
                ],
                move |value, _, cx| {
                    memory.update(cx, |memory, cx| {
                        memory.tree_view = value;
                        cx.notify();
                    })
                },
                cx,
            );
            let gallery = PanelRoute::Gallery {
                project_id: self.context.project_id.clone(),
                session_id: self.context.session_id.clone(),
            };
            let offers_gallery = self.panels.can_open(gallery.clone(), window, cx);
            let panels = self.panels.clone();
            bar.child(div().pl(px(4.)).child(toggle))
                .child(div().flex_1())
                .when(offers_gallery, |bar| {
                    bar.child(tool_button(
                        "open-gallery",
                        "images",
                        18.,
                        true,
                        cx,
                        move |_, window, cx| panels.open(gallery.clone(), window, cx),
                    ))
                })
        } else {
            let (panels, context) = (self.panels.clone(), self.context.clone());
            let new_file = tool_button(
                "new-file",
                "plus",
                18.,
                scope.is_some(),
                cx,
                move |_, _, cx| {
                    let view: AnyView = cx
                        .new(|_| NewFileSheet::new(panels.clone(), context.clone(), String::new()))
                        .into();
                    panels.present(view, false, cx);
                },
            );
            let new_folder = tool_button(
                "new-folder",
                "folder-plus",
                18.,
                scope.is_some(),
                cx,
                cx.listener(|this, _, _, cx| this.create_folder_at_selection(cx)),
            );
            bar.child(new_file).child(new_folder).child(div().flex_1())
        }
    }

    fn tree_row(
        &mut self,
        row: TreeRow,
        name: String,
        selected: bool,
        expands_all: bool,
        offers_menu: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let mut tint = p.primary;
        tint.a = 0.1;
        let path = row.entry.path.clone();
        let is_directory = row.entry.is_directory;
        let tapped = row.clone();
        div()
            .id(SharedString::from(format!("tree:{path}")))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .min_h(px(44.))
            .pl(px(indent(row.depth)))
            .pr(px(8.))
            .rounded(px(6.))
            .when(selected, |r| r.bg(tint))
            .text_color(if selected { p.fg } else { p.t200 })
            .child(
                div()
                    .size(px(24.))
                    .mr(px(4.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if is_directory {
                        icon(
                            if row.is_expanded {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            16.,
                            p.t400,
                        )
                        .into_any_element()
                    } else {
                        crate::ui::file_type_icons::render(&path, 15., p.fg, p.t400)
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_style(TextStyle::new(14.).weight(500.))
                    .child(name),
            )
            .on_click(
                cx.listener(move |this, _, window, cx| this.tap(&tapped, expands_all, window, cx)),
            )
            .when(offers_menu, |row| {
                let this = cx.entity().downgrade();
                row.child(long_press_target(move |_, cx| {
                    this.update(cx, |this, cx| {
                        this.open_menu(path.clone(), is_directory, cx)
                    })
                    .ok();
                }))
            })
    }
}

impl Render for FilesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let toolbar = self.toolbar(window, cx);
        let content = match self.scope.clone() {
            None => div().into_any_element(),
            Some(scope) => {
                let shows_changed = self.shows_changed(cx);
                if shows_changed && self.changed.is_empty() {
                    sheet_hint("No changes yet", cx).into_any_element()
                } else {
                    let memory = self.panels.memory.read(cx);
                    let root_open = shows_changed || memory.is_expanded("", &scope);
                    let selected = memory.selected(&scope).map(str::to_owned);
                    let renaming = memory
                        .renaming
                        .as_ref()
                        .filter(|(s, _)| *s == scope)
                        .map(|(_, path)| path.clone());
                    let rows = self.rows(cx);
                    let read_only = scope.is_run();
                    // Tapping the root opens and closes the tree (the changed view is always open).
                    let root = self.tree_row(
                        TreeRow {
                            entry: FileTreeEntry::new("", true),
                            depth: 0,
                            is_expanded: root_open,
                        },
                        self.root_name.clone(),
                        false,
                        shows_changed,
                        !read_only,
                        cx,
                    );
                    let mut list = div()
                        .id("files-tree")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .px(px(4.))
                        .py(px(6.))
                        .flex()
                        .flex_col()
                        .child(root);
                    for row in rows {
                        if renaming.as_deref() == Some(row.entry.path.as_str()) {
                            let input = self.rename_field(
                                &row.entry.path,
                                row.entry.is_directory,
                                window,
                                cx,
                            );
                            let mut tint = p.primary;
                            tint.a = 0.1;
                            list = list.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .min_h(px(44.))
                                    .pl(px(indent(row.depth) + 28.))
                                    .pr(px(8.))
                                    .rounded(px(6.))
                                    .bg(tint)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_h(px(30.))
                                            .flex()
                                            .items_center()
                                            .px(px(6.))
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(p.primary)
                                            .text_style(TextStyle::new(14.).weight(500.))
                                            .child(input),
                                    ),
                            );
                        } else {
                            let is_selected = selected.as_deref() == Some(row.entry.path.as_str());
                            let name = row.entry.name().to_owned();
                            list = list.child(self.tree_row(
                                row,
                                name,
                                is_selected,
                                shows_changed,
                                true,
                                cx,
                            ));
                        }
                    }
                    list.into_any_element()
                }
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(content)
    }
}

/// The delete confirmation (the desktop's dialog).
struct DeleteConfirmation {
    panels: Rc<Panels>,
    context: DockContext,
    pending: PendingDelete,
}

impl Render for DeleteConfirmation {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let name = crate::services::files::file_name(&self.pending.path).to_owned();
        let (panels, context, pending) = (
            self.panels.clone(),
            self.context.clone(),
            self.pending.clone(),
        );
        let back = {
            let (panels, context) = (panels.clone(), context.clone());
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                return_to_dock(&panels, &context, cx)
            }
        };
        div()
            .flex()
            .flex_col()
            .child(crate::ui::sheet_header(
                naming::delete_title(&name),
                back.clone(),
                cx,
            ))
            .child(
                div()
                    .px(px(16.))
                    .pb(px(12.))
                    .text_style(TextStyle::new(14.).line_height(1.5))
                    .text_color(p.t300)
                    .child(naming::delete_message(pending.is_directory)),
            )
            .child(
                div()
                    .px(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        BigButton::new("delete-confirm", "Delete")
                            .destructive()
                            .on_click(move |_, _, cx| {
                                let (panels, context, pending) =
                                    (panels.clone(), context.clone(), pending.clone());
                                cx.spawn(async move |cx| {
                                    let result = panels
                                        .files
                                        .delete(&pending.project_id, &pending.path)
                                        .await;
                                    cx.update(|cx| {
                                        if let Err(error) = result {
                                            panels.toast(error.message, cx);
                                        }
                                        return_to_dock(&panels, &context, cx);
                                    });
                                })
                                .detach();
                            }),
                    )
                    .child(
                        BigButton::new("delete-cancel", "Cancel")
                            .outline()
                            .on_click(back),
                    ),
            )
    }
}

/// A Files sheet's Done or Cancel: the dock comes back on Files.
pub fn return_to_dock(panels: &Rc<Panels>, context: &DockContext, cx: &mut App) {
    let mut files = DockContext::new(
        context.project_id.clone(),
        context.session_id.clone(),
        Some(DockPanel::Files),
    );
    files.reveal_path = None;
    crate::screens::dock::present(panels, files, cx);
}
