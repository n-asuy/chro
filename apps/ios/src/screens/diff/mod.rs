//! A session's changes as a pushed screen: the totals under the title,
//! Unified / Split, and each file under a header that stays below the bar
//! while its body scrolls. Files start closed; the file the dock asked for
//! opens and scrolls into view.
mod bodies;
mod images;

pub use bodies::{code_diff, prose_diff, DiffLayout};

use crate::screens::dock::Panels;
use crate::services::checkout::{CheckoutScope, FileChange};
use crate::services::diff;
use crate::shell::{FileLocation, PanelRoute, Sheets};
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::code_palette::CodePalette;
use crate::ui::floating_bar::{self, capsule_button, glass_capsule, title_block};
use crate::ui::menu::{self, MenuChoice};
use crate::ui::segmented::{segmented, Segment};
use crate::ui::{icon, sheet_header};
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, Context, ElementId, Entity, Image, ImageFormat,
    IntoElement, ScrollHandle, SharedString, Task, WeakEntity, Window,
};
use images::Preview;
use server_contract::DiffChangeKind;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Opening more than this many files at once is left to the user (DIFF_EXPAND_BATCH_SIZE).
const EXPAND_BATCH: usize = 20;
/// A file header's height (`.dfh`: 10pt above and below a 12.5pt line).
const FILE_HEADER: f32 = 36.;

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
    /// A file to bring under the bar once the list has been laid out.
    pending_focus: Option<usize>,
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
            pending_focus: None,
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
                                this.pending_focus = loaded.iter().position(|c| c.path() == focus);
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

    /// Opens every file (the first `EXPAND_BATCH` of many), or closes them all.
    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        if self.expanded.is_empty() {
            if let Some(changes) = &self.changes {
                self.expanded = changes
                    .iter()
                    .take(EXPAND_BATCH)
                    .map(|c| c.path().to_owned())
                    .collect();
            }
        } else {
            self.expanded.clear();
            self.previews.clear();
        }
        cx.notify();
    }

    /// The "…" sheet: open or close every file, or open one in its editor.
    fn show_menu(&mut self, cx: &mut Context<Self>) {
        let Some(changes) = self.changes.clone() else {
            return;
        };
        let sheets = self.panels.shell.sheets.clone();
        let screen = cx.entity().downgrade();
        let view: AnyView = cx
            .new(|_| ChangesMenu {
                screen,
                sheets: sheets.clone(),
                changes,
                any_open: !self.expanded.is_empty(),
            })
            .into();
        sheets.update(cx, |sheets, cx| sheets.present(view, false, cx));
    }

    /// `.dsum`: Unified / Split across the screen.
    fn layout_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let screen = cx.entity().downgrade();
        div().px(px(16.)).pb(px(10.)).child(segmented(
            "diff-layout",
            self.layout,
            vec![
                Segment::new(DiffLayout::Unified, "Unified"),
                Segment::new(DiffLayout::Split, "Split"),
            ],
            move |layout, _, cx| {
                screen
                    .update(cx, |this, cx| {
                        this.layout = layout;
                        cx.notify();
                    })
                    .ok();
            },
            cx,
        ))
    }

    /// `.dfh`: a file's path and counts; a tap opens or closes it.
    fn file_header(
        &self,
        id: &str,
        change: &FileChange,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let p = cx.palette().clone();
        let code = CodePalette::current(cx);
        let path = change.path().to_owned();
        let expanded = self.expanded.contains(&path);
        let counts = if diff::is_image(&path) {
            div()
                .text_style(TextStyle::new(12.))
                .text_color(p.t300)
                .child(match change.diff.change {
                    DiffChangeKind::Added => "Added",
                    DiffChangeKind::Deleted => "Deleted",
                    DiffChangeKind::Renamed => "Renamed",
                    DiffChangeKind::Copied => "Copied",
                    _ => "Image",
                })
        } else {
            let stats = counts_of(change);
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .text_style(TextStyle::new(12.).mono())
                .when(stats.additions > 0, |row| {
                    row.child(
                        div()
                            .text_color(code.addition_text)
                            .child(format!("+{}", stats.additions)),
                    )
                })
                .when(stats.deletions > 0, |row| {
                    row.child(
                        div()
                            .text_color(code.deletion_text)
                            .child(format!("\u{2212}{}", stats.deletions)),
                    )
                })
        };
        div()
            .id(SharedString::from(format!("{id}-{path}")))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(16.))
            .h(px(FILE_HEADER))
            .bg(p.bg.opacity(0.92))
            .active(|s| s.bg(p.pressed))
            .child(icon(
                if expanded {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                14.,
                p.t300,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_style(TextStyle::new(12.5).weight(500.).mono())
                    .text_color(p.fg)
                    .child(path.clone()),
            )
            .child(counts)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(&path, cx)))
    }

    /// `.dfile`: a file's header and, when open, its body.
    fn file(&mut self, change: &FileChange, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let path = change.path().to_owned();
        let header = self.file_header("file", change, cx);
        let body = self.expanded.contains(&path).then(|| {
            let (old, new) = (change.old_content(), change.new_content());
            let builds = should_build(change);
            if diff::is_image(&path) {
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
            }
        });
        div()
            .flex()
            .flex_col()
            .border_t(px(0.5))
            .border_color(p.border)
            .child(header)
            .children(body)
    }

    /// The header of the open file whose body runs under the bar, pinned
    /// below it until the file's end pushes it up.
    fn pinned_header(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let changes = self.changes.clone()?;
        let viewport = self.scroll.bounds();
        // Children are laid out before the scroll moves them.
        let line = viewport.top() + px(floating_bar::HEIGHT) - self.scroll.offset().y;
        let (index, bounds) = changes.iter().enumerate().find_map(|(index, change)| {
            let bounds = self.scroll.bounds_for_item(index + 1)?;
            (self.expanded.contains(change.path()) && bounds.top() < line && bounds.bottom() > line)
                .then_some((index, bounds))
        })?;
        let bottom = bounds.bottom() + self.scroll.offset().y - viewport.top();
        let top = (bottom - px(FILE_HEADER)).min(px(floating_bar::HEIGHT));
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(top)
                .child(self.file_header("pinned", &changes[index], cx))
                .into_any_element(),
        )
    }
}

impl Render for DiffScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(index) = self.pending_focus {
            // The layout switch is the list's first child.
            if let Some(file) = self.scroll.bounds_for_item(index + 1) {
                let under_bar = self.scroll.bounds().top() + px(floating_bar::HEIGHT) - file.top();
                self.scroll
                    .set_offset(gpui::point(px(0.), under_bar.min(px(0.))));
                self.pending_focus = None;
            }
            window.request_animation_frame();
        }
        let p = cx.palette().clone();
        let code = CodePalette::current(cx);
        let below_bar = px(floating_bar::HEIGHT + 8.);
        let centered = |child: AnyElement| {
            div()
                .size_full()
                .pt(below_bar)
                .px(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_style(TextStyle::new(14.))
                .child(child)
                .into_any_element()
        };
        let body = match (self.changes.clone(), self.failure.clone()) {
            (_, Some(failure)) => centered(
                div()
                    .text_color(p.destructive)
                    .child(failure)
                    .into_any_element(),
            ),
            (None, None) => centered(fluid_ui::spinner::spinner(p.t300, 20.).into_any_element()),
            (Some(changes), None) if changes.is_empty() => centered(
                div()
                    .text_color(p.t300)
                    .child("No file changes yet.")
                    .into_any_element(),
            ),
            (Some(changes), None) => {
                let mut list = div()
                    .id("diff-files")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
                    .pt(below_bar)
                    .pb(px(40.))
                    .flex()
                    .flex_col()
                    .child(self.layout_switch(cx));
                for change in changes.iter() {
                    list = list.child(self.file(change, cx));
                }
                list.into_any_element()
            }
        };
        let subtitle = match &self.changes {
            Some(changes) => {
                let (additions, deletions) = changes.iter().fold((0, 0), |(a, d), change| {
                    let stats = counts_of(change);
                    (a + stats.additions, d + stats.deletions)
                });
                div()
                    .flex()
                    .flex_row()
                    .child(format!(
                        "{} {} · ",
                        changes.len(),
                        if changes.len() == 1 { "file" } else { "files" }
                    ))
                    .child(
                        div()
                            .text_color(code.addition_text)
                            .child(format!("+{additions}")),
                    )
                    .child("\u{a0}")
                    .child(
                        div()
                            .text_color(code.deletion_text)
                            .child(format!("\u{2212}{deletions}")),
                    )
            }
            None => div(),
        };
        let panels = self.panels.clone();
        let tools = glass_capsule(cx)
            .child(
                capsule_button("diff-toggle-all", "chevrons-down-up", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx))),
            )
            .child(
                capsule_button("diff-more", "ellipsis", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.show_menu(cx))),
            );
        let pinned = self.pinned_header(cx);
        div()
            .relative()
            .size_full()
            .bg(p.bg)
            .child(body)
            .children(pinned)
            .child(floating_bar::top_fade(px(floating_bar::HEIGHT), cx))
            .child(floating_bar::floating_bar(
                "diff-bar",
                Box::new(move |_, cx| panels.back(cx)),
                title_block("Changes", subtitle, cx),
                Some(tools.into_any_element()),
                cx,
            ))
    }
}

/// A file's added and removed lines: counted from its contents when the
/// phone diffs them, else as the server counted them.
fn counts_of(change: &FileChange) -> diff::Stats {
    let counted = should_build(change)
        .then(|| diff::stats(change.old_content(), change.new_content()))
        .flatten();
    counted.unwrap_or(diff::Stats {
        additions: change.diff.additions.unwrap_or(0),
        deletions: change.diff.deletions.unwrap_or(0),
    })
}

/// The "…" sheet of the changes screen.
struct ChangesMenu {
    screen: WeakEntity<DiffScreen>,
    sheets: Entity<Sheets>,
    changes: Rc<Vec<FileChange>>,
    any_open: bool,
}

impl Render for ChangesMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let close = cx.listener(|this, _, _, cx| this.sheets.update(cx, |s, cx| s.dismiss(cx)));
        let toggle_title = if self.any_open {
            "Collapse All".to_owned()
        } else if self.changes.len() > EXPAND_BATCH {
            format!("Expand First {EXPAND_BATCH}")
        } else {
            "Expand All".to_owned()
        };
        let toggle = {
            let (screen, sheets) = (self.screen.clone(), self.sheets.clone());
            MenuChoice::new("changes-toggle-all", toggle_title)
                .icon("chevrons-down-up")
                .on_click(move |_, _, cx| {
                    sheets.update(cx, |s, cx| s.dismiss(cx));
                    screen.update(cx, |screen, cx| screen.toggle_all(cx)).ok();
                })
                .into_any_element()
        };
        let opens = self
            .changes
            .iter()
            .filter(|change| change.diff.change != DiffChangeKind::Deleted)
            .enumerate()
            .map(|(index, change)| {
                let (screen, sheets) = (self.screen.clone(), self.sheets.clone());
                let path = change.path().to_owned();
                MenuChoice::new(
                    ElementId::from(("changes-open", index)),
                    format!("Open {}", crate::services::files::file_name(&path)),
                )
                .icon("external-link")
                .on_click(move |_, window, cx| {
                    sheets.update(cx, |s, cx| s.dismiss(cx));
                    screen
                        .update(cx, |screen, cx| screen.open(&path, window, cx))
                        .ok();
                })
                .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .line_height(gpui::relative(menu::NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(sheet_header("Changes", close, cx))
            .child(menu::menu(std::iter::once(toggle).chain(opens)))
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
