//! The diff tab of a session's run as a pushed screen (diff-viewer-panel.tsx):
//! totals, Unified / Split, Collapse All, and a card per file. Cards start
//! collapsed; the file the dock asked for opens and scrolls into view.
mod bodies;
mod images;

pub use bodies::{code_diff, prose_diff, DiffLayout};

use crate::screens::dock::Panels;
use crate::services::checkout::{CheckoutScope, FileChange};
use crate::services::diff;
use crate::shell::{FileLocation, PanelRoute};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::code_palette::CodePalette;
use crate::ui::{icon, icon_button, nav_bar};
use gpui::{
    div, prelude::*, px, App, Context, Image, ImageFormat, IntoElement, ScrollHandle, SharedString,
    Task, Window,
};
use images::Preview;
use server_contract::DiffChangeKind;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Opening more than this many cards at once is left to the user (DIFF_EXPAND_BATCH_SIZE).
const EXPAND_BATCH: usize = 20;

pub struct DiffScreen {
    panels: Rc<Panels>,
    session_id: String,
    focus_path: Option<String>,
    project_id: Option<String>,
    changes: Option<Rc<Vec<FileChange>>>,
    run_id: String,
    expanded: HashSet<String>,
    layout: DiffLayout,
    failure: Option<String>,
    previews: HashMap<String, Preview>,
    scroll: ScrollHandle,
    _follow: Task<()>,
}

impl DiffScreen {
    pub fn new(
        panels: Rc<Panels>,
        session_id: String,
        focus_path: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let follow = Self::follow(panels.clone(), session_id.clone(), cx);
        Self {
            panels,
            session_id,
            focus_path,
            project_id: None,
            changes: None,
            run_id: String::new(),
            expanded: HashSet::new(),
            layout: DiffLayout::Unified,
            failure: None,
            previews: HashMap::new(),
            scroll: ScrollHandle::new(),
            _follow: follow,
        }
    }

    /// Reloads the run's diff whenever its worktree changes.
    fn follow(panels: Rc<Panels>, session_id: String, cx: &mut Context<Self>) -> Task<()> {
        let mut updates = panels
            .source_control
            .updates(CheckoutScope::Run(session_id.clone()));
        cx.spawn(async move |this, cx| {
            let project = project_of(&panels, &session_id).await;
            this.update(cx, |this, _| this.project_id = project).ok();
            while updates.recv().await.is_some() {
                // Pin both image requests to the run that produced this snapshot.
                let loaded = async {
                    let run = panels.calls.run(&session_id).await?;
                    let changes = panels.calls.diff_snapshot(&run.id, false).await?;
                    Ok::<_, crate::api::ApiError>((run.id, changes))
                }
                .await;
                let alive = this.update(cx, |this, cx| {
                    match loaded {
                        Ok((run_id, loaded)) => {
                            this.failure = None;
                            this.run_id = run_id;
                            // The base can move even when the new file signature is unchanged.
                            this.previews.clear();
                            // Files that disappeared lose their open state; nothing else reopens.
                            let paths: HashSet<String> =
                                loaded.iter().map(|c| c.path().to_owned()).collect();
                            this.expanded.retain(|p| paths.contains(p));
                            let first = this.changes.is_none();
                            if let Some(focus) = this
                                .focus_path
                                .clone()
                                .filter(|f| first && paths.contains(f))
                            {
                                this.expanded.insert(focus.clone());
                                if let Some(index) = loaded.iter().position(|c| c.path() == focus) {
                                    this.scroll.scroll_to_top_of_item(index);
                                }
                            }
                            this.changes = Some(Rc::new(loaded));
                        }
                        Err(error) => this.failure = Some(error.message),
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
    }

    fn toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(path) {
            self.expanded.insert(path.to_owned());
        } else {
            self.previews.remove(path);
        }
        cx.notify();
    }

    fn open(&self, path: &str, window: &mut Window, cx: &mut App) {
        self.panels.open(
            PanelRoute::File(FileLocation {
                project_id: self.project_id.clone().unwrap_or_default(),
                session_id: Some(self.session_id.clone()),
                path: path.to_owned(),
                line: None,
            }),
            window,
            cx,
        );
    }

    /// `.dhead`: totals and the layout and expansion buttons.
    fn header(&mut self, changes: &[FileChange], cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let code = CodePalette::current(cx);
        let additions: usize = changes.iter().map(|c| c.diff.additions.unwrap_or(0)).sum();
        let deletions: usize = changes.iter().map(|c| c.diff.deletions.unwrap_or(0)).sum();
        let all_collapsed = self.expanded.is_empty();
        let expand_title = if !all_collapsed {
            "Collapse All".to_owned()
        } else if changes.len() > EXPAND_BATCH {
            format!("Expand First {EXPAND_BATCH}")
        } else {
            "Expand All".to_owned()
        };
        let first: Vec<String> = changes
            .iter()
            .take(EXPAND_BATCH)
            .map(|c| c.path().to_owned())
            .collect();
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .pl(px(16.))
            .pr(px(12.))
            .pt(px(2.))
            .pb(px(8.))
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .text_style(TextStyle::new(13.))
                    .whitespace_nowrap()
                    .child(div().text_color(p.t300).child(format!(
                        "{} {} changed",
                        changes.len(),
                        if changes.len() == 1 { "file" } else { "files" }
                    )))
                    .child(
                        div()
                            .text_color(code.addition_text)
                            .child(format!("+{additions}")),
                    )
                    .child(
                        div()
                            .text_color(code.deletion_text)
                            .child(format!("-{deletions}")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .child(layout_button(
                        "unified",
                        "Unified",
                        self.layout == DiffLayout::Unified,
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.layout = DiffLayout::Unified;
                            cx.notify();
                        }),
                    ))
                    .child(layout_button(
                        "split",
                        "Split",
                        self.layout == DiffLayout::Split,
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.layout = DiffLayout::Split;
                            cx.notify();
                        }),
                    ))
                    .child(div().w(px(1.)).h(px(16.)).bg(p.border))
                    .child(layout_button(
                        "expansion",
                        &expand_title,
                        false,
                        cx,
                        cx.listener(move |this, _, _, cx| {
                            if this.expanded.is_empty() {
                                this.expanded = first.iter().cloned().collect();
                            } else {
                                this.expanded.clear();
                                this.previews.clear();
                            }
                            cx.notify();
                        }),
                    )),
            )
    }

    /// `.dcard`: one file's header and, when open, its body.
    fn card(
        &mut self,
        index: usize,
        change: &FileChange,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let code = CodePalette::current(cx);
        let path = change.path().to_owned();
        let image = diff::is_image(&path);
        let (old, new) = (change.old_content(), change.new_content());
        let builds = should_build(change);
        let stats = builds.then(|| diff::stats(old, new)).flatten();
        let additions = stats.map_or(change.diff.additions.unwrap_or(0), |s| s.additions);
        let deletions = stats.map_or(change.diff.deletions.unwrap_or(0), |s| s.deletions);
        let expanded = self.expanded.contains(&path);
        let toggled = path.clone();
        let opened = path.clone();
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .px(px(4.))
            .py(px(2.))
            .min_h(px(48.))
            .child(icon_button(
                SharedString::from(format!("toggle-{index}")),
                if expanded {
                    "chevron-up"
                } else {
                    "chevron-right"
                },
                cx,
                cx.listener(move |this, _, _, cx| this.toggle(&toggled, cx)),
            ))
            .child(
                div()
                    .id(SharedString::from(format!("path-{index}")))
                    .flex_1()
                    .min_w_0()
                    .overflow_x_scroll()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.))
                            .flex_none()
                            .whitespace_nowrap()
                            .text_style(TextStyle::new(12.5).mono())
                            .text_color(p.t300)
                            .child(icon(if image { "image" } else { "file-text" }, 13., p.t300))
                            .child(path.clone())
                            .map(|row| {
                                if image {
                                    row.child(match change.diff.change {
                                        DiffChangeKind::Added => "Added",
                                        DiffChangeKind::Deleted => "Deleted",
                                        DiffChangeKind::Renamed => "Renamed",
                                        DiffChangeKind::Copied => "Copied",
                                        _ => "Image",
                                    })
                                } else {
                                    row.child(
                                        div()
                                            .text_color(code.addition_text)
                                            .child(format!("+{additions}")),
                                    )
                                    .child(
                                        div()
                                            .text_color(code.deletion_text)
                                            .child(format!("-{deletions}")),
                                    )
                                }
                            }),
                    ),
            )
            .when(change.diff.change != DiffChangeKind::Deleted, |row| {
                row.child(icon_button(
                    SharedString::from(format!("open-{index}")),
                    "external-link",
                    cx,
                    cx.listener(move |this, _, window, cx| this.open(&opened, window, cx)),
                ))
            });
        let body = expanded.then(|| {
            let content = if image {
                let preview = self
                    .previews
                    .entry(path.clone())
                    .or_insert_with(|| Preview::load(&self.panels.calls, &self.run_id, change, cx));
                preview.body(&path, self.layout, cx)
            } else if builds && diff::is_prose(&path) && !change.diff.is_binary {
                prose_diff(old, new, self.layout, cx).into_any_element()
            } else if builds {
                code_diff(&path, old, new, self.layout, cx).into_any_element()
            } else {
                note(&fallback_text(change), false, cx).into_any_element()
            };
            div().border_t_1().border_color(p.border).child(content)
        });
        div()
            .flex()
            .flex_col()
            .bg(p.bg)
            .border_1()
            .border_color(p.border)
            .child(header)
            .children(body)
    }
}

impl Render for DiffScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let panels = self.panels.clone();
        let close = {
            let panels = panels.clone();
            icon_button("close-diff", "x", cx, move |_, _, cx| panels.back(cx))
        };
        let bar = nav_bar(
            "Diff",
            Some(Box::new(move |_, cx| panels.back(cx))),
            Some(close.into_any_element()),
            cx,
        );
        let body = match (self.changes.clone(), self.failure.clone()) {
            (_, Some(failure)) => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .px(px(24.))
                .text_center()
                .text_style(TextStyle::new(14.))
                .text_color(p.destructive)
                .child(failure)
                .into_any_element(),
            (None, None) => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(fluid_ui::spinner::spinner(p.t300, 20.))
                .into_any_element(),
            (Some(changes), None) => {
                let header = self.header(&changes, cx);
                let content = if changes.is_empty() {
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_style(TextStyle::new(14.))
                        .text_color(p.t300)
                        .child("No file changes yet.")
                        .into_any_element()
                } else {
                    let mut list = div()
                        .id("diff-cards")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .px(px(12.))
                        .pt(px(8.))
                        .pb(px(40.))
                        .flex()
                        .flex_col()
                        .gap(px(16.));
                    for (index, change) in changes.iter().enumerate() {
                        list = list.child(self.card(index, change, cx));
                    }
                    list.into_any_element()
                };
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(content)
                    .into_any_element()
            }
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

/// The project a session belongs to (its file screen needs it).
pub async fn project_of(panels: &Panels, session_id: &str) -> Option<String> {
    use server_contract::operator::routes::SESSION;
    let session = panels
        .calls
        .client()
        .route(&SESSION, &[session_id], &[], None)
        .await
        .ok()?;
    Some(session.project.id.to_string())
}

/// shouldBuildInlineDiff without the expansion check.
fn should_build(change: &FileChange) -> bool {
    let (old, new) = (change.old_content(), change.new_content());
    !diff::is_image(change.path())
        && old != new
        && !change.diff.content_omitted
        && diff::is_inline(old, new)
        && !(old.is_empty() && new.is_empty())
}

fn fallback_text(change: &FileChange) -> String {
    let (old, new) = (change.old_content(), change.new_content());
    if change.diff.is_binary {
        return "Binary file changed.".into();
    }
    if change.diff.content_omitted || !diff::is_inline(old, new) {
        return "Content omitted due to file size. Open in editor to view.".into();
    }
    if old == new {
        return if change.diff.change == DiffChangeKind::Renamed {
            "File renamed with no content changes.".into()
        } else {
            "No content changes to display.".into()
        };
    }
    "Failed to render diff for this file.".into()
}

fn note(text: &str, centered: bool, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .w_full()
        .px(px(16.))
        .pt(px(if centered { 32. } else { 8. }))
        .pb(px(if centered { 32. } else { 16. }))
        .when(centered, |n| {
            n.flex().justify_center().text_style(TextStyle::new(12.))
        })
        .when(!centered, |n| n.text_style(TextStyle::new(12.).mono()))
        .text_color(p.t300)
        .child(text.to_owned())
}

/// `.dbtn`: Unified, Split, Collapse All.
fn layout_button(
    id: &'static str,
    title: &str,
    on: bool,
    cx: &App,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .id(id)
        .px(px(10.))
        .h(px(36.))
        .flex()
        .items_center()
        .rounded(px(6.))
        .when(on, |b| b.bg(p.muted))
        .text_style(TextStyle::new(13.).weight(500.))
        .text_color(p.t200)
        .child(title.to_owned())
        .on_click(on_click)
}

/// An image file's bytes as a GPUI image, by extension (SVG included).
pub fn image_of(path: &str, bytes: Vec<u8>) -> Option<Arc<Image>> {
    let format = match crate::services::editor::extension(path).as_str() {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "gif" => ImageFormat::Gif,
        "webp" => ImageFormat::Webp,
        "svg" => ImageFormat::Svg,
        "bmp" => ImageFormat::Bmp,
        "tif" | "tiff" => ImageFormat::Tiff,
        "ico" => ImageFormat::Ico,
        _ => return None,
    };
    Some(Arc::new(Image::from_bytes(format, bytes)))
}
