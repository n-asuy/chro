//! "Select workspace" (folder-picker-dialog.tsx): browse the desktop's
//! folders, then open the chosen one as a project (lib/open-workspace.ts)
//! (SwiftUI app: Onboarding/FolderPickerScreen.swift).
use crate::screens::sessions::store::Workspace;
use crate::services::projects::{DirectoryEntry, DirectoryListing, ProjectSummary};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::menu::NATURAL_LINE_HEIGHT;
use crate::ui::{icon, nav_bar, BigButton};
use chrono::Utc;
use gpui::{
    div, prelude::*, px, AnyElement, App, Context, ElementId, Entity, IntoElement, Task, Window,
};
use std::rc::Rc;

pub type OnCancel = Rc<dyn Fn(&mut Window, &mut App)>;
pub type OnOpened = Rc<dyn Fn(ProjectSummary, &mut Window, &mut App)>;

pub struct FolderPickerScreen {
    workspace: Entity<Workspace>,
    on_cancel: OnCancel,
    on_opened: OnOpened,
    path: Option<String>,
    listing: Option<DirectoryListing>,
    error: Option<String>,
    loading: bool,
    opening: bool,
    load: Option<Task<()>>,
}

impl FolderPickerScreen {
    pub fn new(
        workspace: Entity<Workspace>,
        on_cancel: OnCancel,
        on_opened: OnOpened,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut screen = Self {
            workspace,
            on_cancel,
            on_opened,
            path: None,
            listing: None,
            error: None,
            loading: true,
            opening: false,
            load: None,
        };
        screen.go_home(cx);
        screen
    }

    fn go_home(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        let projects = self.workspace.read(cx).services.projects.clone();
        self.load = Some(cx.spawn(async move |this, cx| {
            let home = projects.home_directory().await;
            this.update(cx, |this, cx| match home {
                Ok(path) => this.go(path, cx),
                Err(error) => {
                    this.error = Some(error.message);
                    this.loading = false;
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn go(&mut self, target: String, cx: &mut Context<Self>) {
        self.path = Some(target.clone());
        self.loading = true;
        self.error = None;
        let projects = self.workspace.read(cx).services.projects.clone();
        self.load = Some(cx.spawn(async move |this, cx| {
            let listing = projects.list_directory(&target).await;
            this.update(cx, |this, cx| {
                match listing {
                    Ok(listing) => this.listing = Some(listing),
                    Err(error) => {
                        this.listing = None;
                        this.error = Some(error.message);
                    }
                }
                this.loading = false;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    fn select(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        self.opening = true;
        cx.notify();
        let projects = self.workspace.read(cx).services.projects.clone();
        let handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let result = projects.open_workspace(&path, Utc::now()).await;
            let _ = handle.update(cx, |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.opening = false;
                    cx.notify();
                    match result {
                        Ok(project) => (this.on_opened.clone())(project, window, cx),
                        Err(error) => this.workspace.update(cx, |w, cx| {
                            w.toast("Failed to open workspace", Some(error.message), cx)
                        }),
                    }
                })
                .ok();
            });
        })
        .detach();
    }

    fn row(
        &self,
        index: usize,
        entry: &DirectoryEntry,
        directory: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = cx.palette().clone();
        let content = |row: gpui::Stateful<gpui::Div>| {
            row.px(px(10.))
                .min_h(px(44.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .rounded(px(4.))
                .child(icon(
                    if entry.is_directory { "folder" } else { "file" },
                    17.,
                    p.t300,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .text_style(TextStyle::new(15.))
                        .text_color(p.fg)
                        .child(entry.name.clone()),
                )
                .when(entry.is_git_repository, |row| row.child(git_chip(cx)))
                .when(entry.is_directory, |row| {
                    row.child(icon("chevron-right", 16., p.t300))
                })
        };
        let row = content(div().id(ElementId::Name(format!("folder-{index}").into())));
        if entry.is_directory {
            let target = DirectoryListing::child(directory, &entry.name);
            row.active(|s| s.bg(p.bg80))
                .on_click(cx.listener(move |this, _, _, cx| this.go(target.clone(), cx)))
                .into_any_element()
        } else {
            row.opacity(0.5).into_any_element()
        }
    }
}

impl Render for FolderPickerScreen {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let parent = self.path.as_deref().and_then(DirectoryListing::parent);
        let on_cancel = self.on_cancel.clone();
        let back: crate::ui::Action = Box::new(move |window, cx| on_cancel(window, cx));
        let body: Vec<AnyElement> = if self.loading {
            vec![div()
                .p(px(16.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .text_style(TextStyle::new(14.))
                .text_color(p.t300)
                .child(fluid_ui::spinner::spinner(p.t300, 16.))
                .child("Loading...")
                .into_any_element()]
        } else if let Some(error) = &self.error {
            vec![div()
                .p(px(16.))
                .text_style(TextStyle::new(14.))
                .text_color(p.destructive)
                .child(error.clone())
                .into_any_element()]
        } else if let Some(listing) = self.listing.clone() {
            if listing.entries.is_empty() {
                vec![div()
                    .p(px(16.))
                    .text_style(TextStyle::new(14.))
                    .text_color(p.t300)
                    .child("Empty directory")
                    .into_any_element()]
            } else {
                listing
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| self.row(index, entry, &listing.path, cx))
                    .collect()
            }
        } else {
            Vec::new()
        };
        let is_git = self.listing.as_ref().is_some_and(|l| l.is_git_repository);
        let square = |id: &'static str, glyph: &'static str, enabled: bool| {
            div()
                .id(id)
                .w(px(44.))
                .h(px(40.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .border_1()
                .border_color(p.border)
                .when(!enabled, |b| b.opacity(0.5))
                .active(|s| s.bg(p.pressed))
                .child(icon(glyph, 17., p.fg))
        };
        div()
            .line_height(gpui::relative(NATURAL_LINE_HEIGHT))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .child(nav_bar(
                "Select workspace",
                Some(back),
                Some(div().size(px(44.)).into_any_element()),
                cx,
            ))
            .child(
                div()
                    .px(px(20.))
                    .pb(px(10.))
                    .flex()
                    .justify_center()
                    .text_center()
                    .text_style(TextStyle::new(13.5))
                    .text_color(p.t300)
                    .child("Choose a folder to open as your workspace"),
            )
            .child(
                div()
                    .px(px(16.))
                    .pt(px(4.))
                    .pb(px(10.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        square("folder-home", "house", true)
                            .on_click(cx.listener(|this, _, _, cx| this.go_home(cx))),
                    )
                    .child({
                        let button = square("folder-parent", "chevron-up", parent.is_some());
                        match parent {
                            Some(parent) => button
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.go(parent.clone(), cx)),
                                )
                                .into_any_element(),
                            None => button.into_any_element(),
                        }
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_style(TextStyle::new(14.))
                            .text_color(p.t300)
                            .child(self.path.clone().unwrap_or_else(|| "Home".into())),
                    )
                    .when(is_git, |row| row.child(git_chip(cx))),
            )
            .child(
                div()
                    .id("folder-list")
                    .flex_1()
                    .min_h_0()
                    .mx(px(16.))
                    .p(px(4.))
                    .rounded(px(6.))
                    .bg(p.bg90)
                    .border_1()
                    .border_color(p.border)
                    .overflow_y_scroll()
                    .child(div().flex().flex_col().children(body)),
            )
            .child(
                div()
                    .px(px(16.))
                    .pt(px(12.))
                    .pb(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        BigButton::new("folder-select", "Select")
                            .enabled(self.path.is_some() && !self.opening)
                            .on_click(cx.listener(|this, _, window, cx| this.select(window, cx))),
                    )
                    .child(
                        BigButton::new("folder-cancel", "Cancel")
                            .outline()
                            .on_click(cx.listener(|this, _, window, cx| {
                                (this.on_cancel.clone())(window, cx)
                            })),
                    ),
            )
    }
}

/// `.gitchip`
pub fn git_chip(cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .bg(p.bg80)
        .text_style(TextStyle::new(12.))
        .text_color(p.t300)
        .child("Git")
}
