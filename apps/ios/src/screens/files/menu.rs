//! The Files panel's sheets (SwiftUI app: Files/TreeMenuSheet.swift;
//! tree-context-menu.tsx, move-selection-dialog.tsx): a row's long-press
//! menu, New file, and Move to…. A session's worktree is read-only: only the
//! path copies are offered there.
use super::{return_to_dock, PendingDelete};
use crate::screens::dock::{sheet_hint, DockContext, Panels};
use crate::services::checkout::CheckoutScope;
use crate::services::files::{file_name, naming, parent, FileTreeEntry, NewEntryKind};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::search_field::{bare_input, search_field};
use crate::ui::sheet_bar::{back, menu_separator, sheet_bar};
use crate::ui::{icon, sheet_menu, BigButton, MenuItem};
use fluid_ui::text_input::TextInput;
use gpui::{
    div, prelude::*, px, AnyView, App, AsyncApp, ClipboardItem, Context, Entity, IntoElement,
    SharedString, Window,
};
use std::rc::Rc;

/// Creates an entry with the default name, then starts its inline rename
/// (files-store `createFile` / `createFolder`). Failures show the server's text.
pub async fn create_entry(
    panels: &Rc<Panels>,
    kind: NewEntryKind,
    directory: &str,
    project_id: &str,
    entries: &[FileTreeEntry],
    cx: &mut AsyncApp,
) {
    let siblings: Vec<&str> = entries
        .iter()
        .filter(|e| parent(&e.path) == directory)
        .map(FileTreeEntry::name)
        .collect();
    let name = naming::new_entry_name(kind, &siblings);
    let path = if directory.is_empty() {
        name
    } else {
        format!("{directory}/{name}")
    };
    let result = if kind == NewEntryKind::Folder {
        panels.files.create_directory(project_id, &path).await
    } else {
        let content = naming::initial_content(kind, directory);
        panels.files.create_file(project_id, &path, &content).await
    };
    cx.update(|cx| match result {
        Ok(()) => panels.memory.update(cx, |memory, cx| {
            memory.begin_rename(&path, &CheckoutScope::Project(project_id.to_owned()));
            cx.notify();
        }),
        Err(error) => panels.toast(error.message, cx),
    });
}

/// The long-press menu of a tree row.
pub struct TreeMenuSheet {
    panels: Rc<Panels>,
    context: DockContext,
    scope: CheckoutScope,
    /// `""` for the project root row.
    path: String,
    is_directory: bool,
    root_name: String,
    entries: Vec<FileTreeEntry>,
}

impl TreeMenuSheet {
    pub fn new(
        panels: Rc<Panels>,
        context: DockContext,
        scope: CheckoutScope,
        path: String,
        is_directory: bool,
        root_name: String,
        entries: Vec<FileTreeEntry>,
    ) -> Self {
        Self {
            panels,
            context,
            scope,
            path,
            is_directory,
            root_name,
            entries,
        }
    }

    fn name(&self) -> String {
        if self.path.is_empty() {
            self.root_name.clone()
        } else {
            file_name(&self.path).to_owned()
        }
    }

    /// Where New file and New folder create: the folder itself, or the file's folder.
    fn target_directory(&self) -> String {
        if self.is_directory {
            self.path.clone()
        } else {
            parent(&self.path).to_owned()
        }
    }

    fn copy(&self, full: bool, cx: &mut Context<Self>) {
        let (panels, context, scope, path) = (
            self.panels.clone(),
            self.context.clone(),
            self.scope.clone(),
            self.path.clone(),
        );
        cx.spawn(async move |_, cx| {
            let text = if full {
                match panels.files.checkout_root(&scope).await {
                    Ok(root) => Some(format!("{root}/{path}")),
                    Err(_) => None,
                }
            } else {
                Some(path)
            };
            cx.update(|cx| {
                if let Some(text) = text {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    return_to_dock(&panels, &context, cx);
                }
            });
        })
        .detach();
    }

    fn create_folder(&self, cx: &mut Context<Self>) {
        let (panels, context, entries, directory) = (
            self.panels.clone(),
            self.context.clone(),
            self.entries.clone(),
            self.target_directory(),
        );
        cx.spawn(async move |_, cx| {
            create_entry(
                &panels,
                NewEntryKind::Folder,
                &directory,
                &context.project_id,
                &entries,
                cx,
            )
            .await;
            cx.update(|cx| return_to_dock(&panels, &context, cx));
        })
        .detach();
    }

    fn duplicate(&self, cx: &mut Context<Self>) {
        let folder = parent(&self.path).to_owned();
        let siblings: Vec<&str> = self
            .entries
            .iter()
            .filter(|e| parent(&e.path) == folder)
            .map(FileTreeEntry::name)
            .collect();
        let copy_name = naming::duplicate_name(&self.name(), self.is_directory, &siblings);
        let target = if folder.is_empty() {
            copy_name
        } else {
            format!("{folder}/{copy_name}")
        };
        let (panels, context, scope, path) = (
            self.panels.clone(),
            self.context.clone(),
            self.scope.clone(),
            self.path.clone(),
        );
        cx.spawn(async move |_, cx| {
            let result = panels.files.copy(&context.project_id, &path, &target).await;
            cx.update(|cx| {
                match result {
                    Ok(()) => panels
                        .memory
                        .update(cx, |memory, _| memory.select(Some(target), &scope)),
                    Err(error) => panels.toast(error.message, cx),
                }
                return_to_dock(&panels, &context, cx);
            });
        })
        .detach();
    }
}

impl Render for TreeMenuSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (panels, context) = (self.panels.clone(), self.context.clone());
        let done = {
            let (panels, context) = (panels.clone(), context.clone());
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                return_to_dock(&panels, &context, cx)
            }
        };
        let copy_rows = |cx: &mut Context<Self>| {
            vec![
                MenuItem::new("copy-full", "Copy Full Path")
                    .icon("copy")
                    .on_click(cx.listener(|sheet, _, _, cx| sheet.copy(true, cx)))
                    .into_any_element(),
                MenuItem::new("copy-relative", "Copy Relative Path")
                    .icon("file-text")
                    .on_click(cx.listener(|sheet, _, _, cx| sheet.copy(false, cx)))
                    .into_any_element(),
            ]
        };
        let mut rows = Vec::new();
        if self.scope.is_run() {
            rows.extend(copy_rows(cx));
        } else {
            let directory = self.target_directory();
            let (new_panels, new_context) = (panels.clone(), context.clone());
            rows.push(
                MenuItem::new("new-file", "New file")
                    .icon("file-plus")
                    .on_click(move |_, _, cx| {
                        let view: AnyView = cx
                            .new(|_| {
                                NewFileSheet::new(
                                    new_panels.clone(),
                                    new_context.clone(),
                                    directory.clone(),
                                )
                            })
                            .into();
                        new_panels.present(view, false, cx);
                    })
                    .into_any_element(),
            );
            rows.push(
                MenuItem::new("new-folder", "New folder")
                    .icon("folder-plus")
                    .on_click(cx.listener(|sheet, _, _, cx| sheet.create_folder(cx)))
                    .into_any_element(),
            );
            if !self.path.is_empty() {
                rows.push(menu_separator(cx).into_any_element());
                let (move_panels, move_context, path, entries) = (
                    panels.clone(),
                    context.clone(),
                    self.path.clone(),
                    self.entries.clone(),
                );
                rows.push(
                    MenuItem::new("move", "Move to…")
                        .icon("folder-input")
                        .on_click(move |_, window, cx| {
                            let view: AnyView = cx
                                .new(|cx| {
                                    MoveSheet::new(
                                        move_panels.clone(),
                                        move_context.clone(),
                                        path.clone(),
                                        entries.clone(),
                                        window,
                                        cx,
                                    )
                                })
                                .into();
                            move_panels.present(view, true, cx);
                        })
                        .into_any_element(),
                );
                rows.push(menu_separator(cx).into_any_element());
                rows.extend(copy_rows(cx));
                rows.push(menu_separator(cx).into_any_element());
                rows.push(
                    MenuItem::new("duplicate", "Duplicate")
                        .icon("copy-plus")
                        .on_click(cx.listener(|sheet, _, _, cx| sheet.duplicate(cx)))
                        .into_any_element(),
                );
                let (rename_panels, rename_context, rename_scope, rename_path) = (
                    panels.clone(),
                    context.clone(),
                    self.scope.clone(),
                    self.path.clone(),
                );
                rows.push(
                    MenuItem::new("rename", "Rename")
                        .icon("pencil")
                        .on_click(move |_, _, cx| {
                            rename_panels.memory.update(cx, |memory, cx| {
                                memory.begin_rename(&rename_path, &rename_scope);
                                cx.notify();
                            });
                            return_to_dock(&rename_panels, &rename_context, cx);
                        })
                        .into_any_element(),
                );
                rows.push(menu_separator(cx).into_any_element());
                let pending = PendingDelete {
                    project_id: context.project_id.clone(),
                    path: self.path.clone(),
                    is_directory: self.is_directory,
                };
                let (delete_panels, delete_context) = (panels.clone(), context.clone());
                rows.push(
                    delete_row(cx, move |_, cx| {
                        let view: AnyView = cx
                            .new(|_| super::DeleteConfirmation {
                                panels: delete_panels.clone(),
                                context: delete_context.clone(),
                                pending: pending.clone(),
                            })
                            .into();
                        delete_panels.present(view, false, cx);
                    })
                    .into_any_element(),
                );
            }
        }
        div()
            .flex()
            .flex_col()
            .child(sheet_bar(self.name(), None, "Done", done, cx))
            .child(sheet_menu(rows))
    }
}

/// The destructive row: `#DC2626` text and glyph.
fn delete_row(cx: &App, on_click: impl Fn(&mut Window, &mut App) + 'static) -> impl IntoElement {
    let red: gpui::Hsla = gpui::rgb(0xDC2626).into();
    let _ = cx;
    div()
        .id("delete")
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .w_full()
        .min_h(px(48.))
        .px(px(10.))
        .py(px(4.))
        .rounded(px(6.))
        .text_style(crate::ui::text::MENU_ITEM)
        .text_color(red)
        .active(|s| s.bg(cx.palette().muted))
        .child(icon("trash-2", 18., red))
        .child(div().flex_1().child("Delete"))
        .on_click(move |_, window, cx| on_click(window, cx))
}

/// New file: Markdown, drawing or Database in a folder.
pub struct NewFileSheet {
    panels: Rc<Panels>,
    context: DockContext,
    directory: String,
}

impl NewFileSheet {
    pub fn new(panels: Rc<Panels>, context: DockContext, directory: String) -> Self {
        Self {
            panels,
            context,
            directory,
        }
    }
}

impl Render for NewFileSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (panels, context) = (self.panels.clone(), self.context.clone());
        let leave = {
            let (panels, context) = (panels.clone(), context.clone());
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                return_to_dock(&panels, &context, cx)
            }
        };
        let rows = NewEntryKind::FILE_KINDS.into_iter().map(|kind| {
            let (panels, context, directory) =
                (panels.clone(), context.clone(), self.directory.clone());
            MenuItem::new(
                SharedString::from(format!("new-{}", kind.label())),
                kind.label(),
            )
            .icon(kind.icon())
            .on_click(move |_, _, cx| {
                let (panels, context, directory) =
                    (panels.clone(), context.clone(), directory.clone());
                cx.spawn(async move |cx| {
                    let scope = CheckoutScope::Project(context.project_id.clone());
                    let entries = panels.files.entries(&scope).await.unwrap_or_default();
                    create_entry(&panels, kind, &directory, &context.project_id, &entries, cx)
                        .await;
                    cx.update(|cx| return_to_dock(&panels, &context, cx));
                })
                .detach();
            })
            .into_any_element()
        });
        div()
            .flex()
            .flex_col()
            .child(sheet_bar(
                "New file",
                back(leave.clone()),
                "Done",
                leave,
                cx,
            ))
            .child(sheet_menu(rows.collect::<Vec<_>>()))
    }
}

/// Move to…: pick a folder of the project, then Move.
pub struct MoveSheet {
    panels: Rc<Panels>,
    context: DockContext,
    path: String,
    entries: Vec<FileTreeEntry>,
    query: Entity<TextInput>,
    destination: Option<String>,
}

impl MoveSheet {
    pub fn new(
        panels: Rc<Panels>,
        context: DockContext,
        path: String,
        entries: Vec<FileTreeEntry>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = bare_input("Search folders…", cx);
        cx.observe(&query, |_, _, cx| cx.notify()).detach();
        Self {
            panels,
            context,
            path,
            entries,
            query,
            destination: None,
        }
    }

    fn move_entry(&mut self, cx: &mut Context<Self>) {
        let Some(destination) = self.destination.clone() else {
            return;
        };
        let target = naming::move_target(&self.path, &destination);
        let (panels, context, from) =
            (self.panels.clone(), self.context.clone(), self.path.clone());
        if self.entries.iter().any(|e| e.path == target) {
            panels.toast("The selected items could not be moved.", cx);
            return;
        }
        cx.spawn(async move |_, cx| {
            let result = panels
                .files
                .rename(&context.project_id, &from, &target)
                .await;
            cx.update(|cx| {
                match result {
                    Ok(()) => {
                        let scope = CheckoutScope::Project(context.project_id.clone());
                        panels.memory.update(cx, |memory, _| {
                            memory.relocate(&from, &target, &scope);
                            memory.select(Some(target.clone()), &scope);
                            if !destination.is_empty() {
                                memory.reveal(&destination, &scope, true);
                            }
                        });
                    }
                    Err(_) => panels.toast("The selected items could not be moved.", cx),
                }
                return_to_dock(&panels, &context, cx);
            });
        })
        .detach();
    }
}

impl Render for MoveSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let folders: Vec<String> = self
            .entries
            .iter()
            .filter(|e| e.is_directory)
            .map(|e| e.path.clone())
            .collect();
        let query = self.query.read(cx).content().to_owned();
        let destinations = naming::move_destinations(&self.path, &folders, &query);
        let (panels, context) = (self.panels.clone(), self.context.clone());
        let cancel = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            return_to_dock(&panels, &context, cx)
        };
        let mut highlight = p.primary;
        highlight.a = 0.1;
        let rows: Vec<gpui::AnyElement> = if destinations.is_empty() {
            vec![sheet_hint("No matching folders", cx).into_any_element()]
        } else {
            destinations
                .into_iter()
                .map(|folder| {
                    let depth = if folder.is_empty() {
                        0
                    } else {
                        folder.split('/').count() - 1
                    };
                    let selected = self.destination.as_deref() == Some(folder.as_str());
                    let label = if folder.is_empty() {
                        naming::PROJECT_ROOT_LABEL.to_owned()
                    } else {
                        file_name(&folder).to_owned()
                    };
                    let chosen = folder.clone();
                    div()
                        .id(SharedString::from(format!("dest:{folder}")))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(12.))
                        .min_h(px(48.))
                        .pl(px(10. + depth as f32 * 14.))
                        .pr(px(10.))
                        .rounded(px(6.))
                        .when(selected, |r| r.bg(highlight))
                        .active(|s| s.bg(p.muted))
                        .child(icon(
                            if folder.is_empty() {
                                "folder-root"
                            } else {
                                "folder"
                            },
                            18.,
                            p.t300,
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_style(crate::ui::text::MENU_ITEM)
                                        .text_color(p.fg)
                                        .child(label),
                                )
                                .when(!folder.is_empty(), |c| {
                                    c.child(
                                        div()
                                            .text_style(TextStyle::new(12.))
                                            .text_color(p.t300)
                                            .child(folder.clone()),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |sheet, _, _, cx| {
                            sheet.destination = Some(chosen.clone());
                            cx.notify();
                        }))
                        .into_any_element()
                })
                .collect()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(sheet_bar("Move 1 items", None, "Cancel", cancel, cx))
            .child(
                div()
                    .px(px(16.))
                    .pb(px(6.))
                    .text_style(TextStyle::new(13.))
                    .text_color(p.t300)
                    .child("Choose a destination folder in this project."),
            )
            .child(div().px(px(10.)).pt(px(4.)).pb(px(6.)).child(search_field(
                &self.query,
                15.,
                None,
                window,
                cx,
            )))
            .child(
                div()
                    .id("move-destinations")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(sheet_menu(rows)),
            )
            .child(
                div().px(px(16.)).pt(px(8.)).child(
                    BigButton::new("move-confirm", "Move")
                        .enabled(self.destination.is_some())
                        .on_click(cx.listener(|sheet, _, _, cx| sheet.move_entry(cx))),
                ),
            )
    }
}
