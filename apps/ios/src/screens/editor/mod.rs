//! A file opened from Files, Search, the diff or the gallery (SwiftUI app:
//! Editor/FileScreen.swift; files-editor.tsx as a pushed screen): the viewer
//! its extension picks, reading the checkout of its location.
mod csv;
mod document;
mod html;
mod media;
mod prose;
mod text_view;

pub use document::{Document, DocumentState, Phase};
pub use text_view::{Layout, TextView};

use crate::screens::diff::{code_diff, DiffLayout};
use crate::screens::dock::Panels;
use crate::services::editor::{file_size_label, ViewerKind};
use crate::services::files::file_name;
use crate::services::preview::HtmlViewMode;
use crate::shell::FileLocation;
use crate::theme::{TextStyle, TextStyled, ThemeExt};
use crate::ui::{icon, icon_button, nav_bar, search_field::bare_input};
use fluid_ui::text_input::TextInput;
use gpui::{
    div, prelude::*, px, AnyElement, AnyView, App, ClickEvent, Context, ElementId, Entity, Hsla,
    IntoElement, KeyDownEvent, SharedString, Window,
};
use html::HtmlPreview;
use std::rc::Rc;

/// The screen of a file, by the viewer its extension picks.
pub fn file_screen(panels: Rc<Panels>, location: FileLocation, cx: &mut App) -> AnyView {
    match ViewerKind::of(&location.path) {
        ViewerKind::Image => cx
            .new(|cx| media::ImageScreen::new(panels, location, cx))
            .into(),
        kind @ (ViewerKind::Pdf | ViewerKind::Video | ViewerKind::Audio) => cx
            .new(|cx| media::MediaScreen::new(panels, location, kind, cx))
            .into(),
        ViewerKind::Csv => cx
            .new(|cx| csv::CsvScreen::new(panels, location, cx))
            .into(),
        ViewerKind::Prose => cx
            .new(|cx| prose::ProseFileScreen::new(panels, location, cx))
            .into(),
        ViewerKind::Html => cx
            .new(|cx| {
                let mut screen = TextFileScreen::new(panels, location, Layout::Code, cx);
                screen.html = Some(HtmlPreview::new());
                screen
            })
            .into(),
        // `.cbase` and drawings open as their text.
        ViewerKind::Code | ViewerKind::Base | ViewerKind::Scene => cx
            .new(|cx| TextFileScreen::new(panels, location, Layout::Code, cx))
            .into(),
    }
}

/// `.navbar` of a file: back, the file name, one trailing action.
pub(crate) fn file_nav_bar(
    panels: &Rc<Panels>,
    path: &str,
    trailing: Option<AnyElement>,
    cx: &App,
) -> impl IntoElement {
    let panels = panels.clone();
    nav_bar(
        file_name(path).to_owned(),
        Some(Box::new(move |_, cx| panels.back(cx))),
        trailing,
        cx,
    )
}

/// A centred line in place of a viewer (Loading file…, the server's error).
pub(crate) fn editor_status(
    text: impl Into<SharedString>,
    error: bool,
    cx: &App,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .flex_1()
        .flex()
        .items_center()
        .justify_center()
        .p(px(24.))
        .text_center()
        .text_style(TextStyle::new(14.))
        .text_color(if error { p.destructive } else { p.t300 })
        .child(text.into())
}

/// A 44pt button around a `size` glyph (the SwiftUI app's `IconButton(size:)`).
pub(crate) fn tool_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    size: f32,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    tinted_tool_button(id, glyph, size, cx.palette().t300, cx, on_click)
}

pub(crate) fn tinted_tool_button(
    id: impl Into<ElementId>,
    glyph: &'static str,
    size: f32,
    tint: Hsla,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let p = cx.palette();
    div()
        .id(id)
        .flex_none()
        .size(px(44.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .active(|s| s.bg(p.pressed))
        .child(icon(glyph, size, tint))
        .on_click(on_click)
}

/// A small labelled button of the file header (the desktop's `size="sm"`
/// header buttons: ghost, or secondary while on).
pub(crate) fn header_toggle(
    id: impl Into<ElementId>,
    glyph: &'static str,
    title: &'static str,
    on: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let p = cx.palette();
    div()
        .id(id)
        .flex_none()
        .h(px(44.))
        .flex()
        .items_center()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .h(px(32.))
                .rounded(px(6.))
                .when(on, |b| b.bg(p.muted))
                .text_color(p.t200)
                .child(icon(glyph, 14., p.t200))
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_style(TextStyle::new(12.5).weight(500.))
                        .child(title),
                ),
        )
        .on_click(on_click)
}

/// The Large file notice: an amber band above a read-only preview.
fn large_file_notice(size: u64, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    let (mut band, mut rule) = (p.amber, p.amber);
    band.a = 0.1;
    rule.a = 0.3;
    div()
        .w_full()
        .px(px(16.))
        .py(px(8.))
        .bg(band)
        .border_b_1()
        .border_color(rule)
        .text_style(TextStyle::new(12.).line_height(1.5))
        .text_color(p.t200)
        .child(format!(
            "Large file ({}). Showing a read-only preview of the beginning of the file; full editing is disabled to keep the app responsive.",
            file_size_label(size)
        ))
}

/// The code and prose layouts: one document, the find bar, and in the code
/// layout the file header with the Changes toggle.
pub struct TextFileScreen {
    panels: Rc<Panels>,
    location: FileLocation,
    layout: Layout,
    document: Entity<Document>,
    view: Entity<TextView>,
    shows_changes: bool,
    find: Option<Entity<TextInput>>,
    /// An HTML file's Preview / Raw toolbar and its page.
    html: Option<HtmlPreview>,
}

impl TextFileScreen {
    pub fn new(
        panels: Rc<Panels>,
        location: FileLocation,
        layout: Layout,
        cx: &mut Context<Self>,
    ) -> Self {
        let document = cx.new(|cx| Document::new(panels.clone(), location.clone(), cx));
        cx.observe(&document, |_, _, cx| cx.notify()).detach();
        let font_size = match layout {
            // The code layout draws two points under the prose size.
            Layout::Code => document::DEFAULT_FONT_SIZE - 2.,
            Layout::Prose => document::DEFAULT_FONT_SIZE,
        };
        let line = location.line.map(|l| l as usize);
        let view = cx.new(|cx| TextView::new(document.clone(), layout, font_size, line, cx));
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        Self {
            panels,
            location,
            layout,
            document,
            view,
            shows_changes: false,
            find: None,
            html: None,
        }
    }

    /// Saves pending edits, then changes the preview (the page shows what is on disk).
    fn save_then(&mut self, change: fn(&mut HtmlPreview), cx: &mut Context<Self>) {
        let flush = self.document.update(cx, |document, cx| document.flush(cx));
        cx.spawn(async move |this, cx| {
            flush.await;
            this.update(cx, |this, cx| {
                if let Some(html) = this.html.as_mut() {
                    change(html);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The HTML toolbar: Refresh preview and Fullscreen while previewing, then Preview and Raw.
    fn html_tools(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let html = self.html.as_ref()?;
        let p = cx.palette().clone();
        let previewing = html.mode() == HtmlViewMode::Preview;
        let fullscreen = html.state.is_fullscreen();
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .when(previewing, |row| {
                    row.child(tool_button(
                        "refresh-preview",
                        "refresh-cw",
                        15.,
                        cx,
                        cx.listener(|this, _, _, cx| this.save_then(|h| h.state.refresh(), cx)),
                    ))
                    .child(
                        div()
                            .size(px(44.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(px(32.))
                                    .rounded(px(6.))
                                    .when(fullscreen, |b| b.bg(p.muted))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(tinted_tool_button(
                                        "fullscreen-preview",
                                        if fullscreen {
                                            "minimize-2"
                                        } else {
                                            "maximize-2"
                                        },
                                        15.,
                                        if fullscreen { p.fg } else { p.t300 },
                                        cx,
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(html) = this.html.as_mut() {
                                                html.state.toggle_fullscreen();
                                            }
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    )
                })
                .child(header_toggle(
                    "preview-mode",
                    "eye",
                    "Preview",
                    previewing,
                    cx,
                    cx.listener(|this, _, _, cx| {
                        this.save_then(|h| h.state.show(HtmlViewMode::Preview), cx)
                    }),
                ))
                .child(header_toggle(
                    "raw-mode",
                    "code",
                    "Raw",
                    !previewing,
                    cx,
                    cx.listener(|this, _, _, cx| {
                        if let Some(html) = this.html.as_mut() {
                            html.state.show(HtmlViewMode::Raw);
                        }
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        )
    }

    fn toggle_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            self.view.update(cx, |view, cx| {
                view.find_query.clear();
                cx.notify();
            });
            return cx.notify();
        }
        let input = bare_input("Find...", cx);
        let view = self.view.clone();
        cx.observe(&input, move |_, input, cx| {
            let query = input.read(cx).content().to_owned();
            view.update(cx, |view, cx| {
                if view.find_query != query {
                    view.find_query = query;
                    view.current_match = 0;
                    view.reveal_match(cx);
                }
            });
        })
        .detach();
        let stepper = self.view.clone();
        input.update(cx, |input, _| {
            input.set_on_submit(move |_, _, cx| step(&stepper, 1, cx));
        });
        window.focus(&input.read(cx).focus_handle(), cx);
        self.find = Some(input);
        cx.notify();
    }

    /// `.fe-head`: the file name, its root-relative path and the Changes toggle.
    fn header(&self, shows_toggle: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let path = self.location.path.clone();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .pl(px(16.))
            .pr(px(10.))
            .pt(px(2.))
            .pb(px(8.))
            .min_h(px(44.))
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex_none()
                    .text_style(TextStyle::new(13.5).weight(500.))
                    .text_color(p.fg)
                    .whitespace_nowrap()
                    .child(file_name(&path).to_owned()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_style(TextStyle::new(13.5))
                    .text_color(p.t300)
                    .child(format!("/{path}")),
            )
            .children(self.html_tools(cx))
            .when(shows_toggle, |row| {
                row.child(header_toggle(
                    "changes-toggle",
                    "git-compare-arrows",
                    "Changes",
                    self.shows_changes,
                    cx,
                    cx.listener(|this, _, _, cx| {
                        this.shows_changes = !this.shows_changes;
                        cx.notify();
                    }),
                ))
            })
    }

    /// `.ffind`: the find-in-file bar.
    fn find_bar(
        &self,
        input: &Entity<TextInput>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = cx.palette().clone();
        let (index, count, query) = {
            let view = self.view.read(cx);
            (
                view.current_match,
                view.match_count(cx),
                view.find_query.clone(),
            )
        };
        let _ = window;
        let step_button =
            |id: &'static str, glyph: &'static str, delta: i32, cx: &mut Context<Self>| {
                let view = self.view.clone();
                div()
                    .id(id)
                    .w(px(40.))
                    .h(px(44.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(glyph, 16., p.t300))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if delta == 0 {
                            this.toggle_find(window, cx);
                        } else {
                            step(&view, delta, cx);
                        }
                    }))
            };
        div().px(px(12.)).py(px(8.)).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .pl(px(10.))
                .pr(px(4.))
                .py(px(2.))
                .rounded(px(8.))
                .bg(p.bg)
                .border_1()
                .border_color(p.border)
                .shadow(crate::ui::elevation::floating_shadow(cx))
                .child(icon("search", 15., p.t300))
                .child(
                    div()
                        .flex_1()
                        .h(px(40.))
                        .pl(px(6.))
                        .flex()
                        .items_center()
                        .text_style(TextStyle::new(15.))
                        .child(input.clone()),
                )
                .child(
                    div()
                        .px(px(4.))
                        .text_style(TextStyle::new(12.5))
                        .text_color(p.t300)
                        .child(text_view::find_counter(index, count, &query)),
                )
                .child(step_button("find-previous", "arrow-up", -1, cx))
                .child(step_button("find-next", "arrow-down", 1, cx))
                .child(step_button("find-close", "x", 0, cx)),
        )
    }
}

/// Moves the current find match by `delta`, wrapping.
fn step(view: &Entity<TextView>, delta: i32, cx: &mut App) {
    view.update(cx, |view, cx| {
        let count = view.match_count(cx) as i32;
        if count == 0 {
            return;
        }
        let index = (view.current_match as i32 % count + delta).rem_euclid(count);
        view.current_match = index as usize;
        view.reveal_match(cx);
    });
}

impl Render for TextFileScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let previewing = self
            .html
            .as_ref()
            .is_some_and(|html| html.mode() == HtmlViewMode::Preview);
        let fullscreen = self
            .html
            .as_ref()
            .is_some_and(|html| html.state.is_fullscreen());
        // Find searches the source; the preview offers none.
        let search = (!previewing).then(|| {
            icon_button(
                "find-in-file",
                "search",
                cx,
                cx.listener(|this, _, window, cx| this.toggle_find(window, cx)),
            )
            .into_any_element()
        });
        let bar =
            (!fullscreen).then(|| file_nav_bar(&self.panels, &self.location.path, search, cx));
        if previewing {
            let toggles = self.document.read(cx).has_changes() || self.shows_changes;
            let header = self.header(toggles, cx).into_any_element();
            let (panels, location) = (self.panels.clone(), self.location.clone());
            let page = self.html.as_mut().map(|html| {
                html.element(&panels, &location, window, cx)
                    .into_any_element()
            });
            return div()
                .size_full()
                .flex()
                .flex_col()
                .bg(p.bg)
                .children(bar)
                .child(header)
                .child(div().flex_1().min_h_0().children(page))
                .into_any_element();
        }
        let document = self.document.read(cx);
        let body = match document.phase.clone() {
            Phase::Loading => editor_status("Loading file…", false, cx).into_any_element(),
            Phase::Failed(message) => editor_status(message, false, cx).into_any_element(),
            Phase::Ready => {
                let truncated = document
                    .state
                    .as_ref()
                    .is_some_and(|s| s.truncated)
                    .then(|| document.state.as_ref().map_or(0, |s| s.size));
                let has_changes = document.has_changes();
                let base = document.base_text();
                let text = document.text();
                let toggles = has_changes || self.shows_changes;
                let find = self
                    .find
                    .clone()
                    .map(|input| self.find_bar(&input, window, cx));
                let content = match (self.shows_changes, base) {
                    (true, Some(base)) => div()
                        .id("file-changes")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(code_diff(
                            &self.location.path,
                            &base,
                            &text,
                            DiffLayout::Split,
                            cx,
                        ))
                        .into_any_element(),
                    _ => {
                        let (scroll, focus) = {
                            let view = self.view.read(cx);
                            (view.scroll.clone(), view.focus_handle())
                        };
                        let keys = self.view.clone();
                        let surface = div()
                            .id("file-text")
                            .flex_1()
                            .min_h_0()
                            .track_focus(&focus)
                            .track_scroll(&scroll)
                            .on_key_down(move |event: &KeyDownEvent, _, cx| {
                                if cfg!(not(target_os = "ios")) {
                                    let key = event.keystroke.key.clone();
                                    keys.update(cx, |view, cx| view.key(&key, cx));
                                }
                            })
                            .child(TextView::element(self.view.clone()));
                        match self.layout {
                            Layout::Code => surface.overflow_scroll().into_any_element(),
                            Layout::Prose => surface.overflow_y_scroll().into_any_element(),
                        }
                    }
                };
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .when_some(truncated, |c, size| c.child(large_file_notice(size, cx)))
                    .when(self.layout == Layout::Code, |c| {
                        c.child(self.header(toggles, cx))
                    })
                    .children(find)
                    .child(content)
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.bg)
            .children(bar)
            .child(body)
            .into_any_element()
    }
}
