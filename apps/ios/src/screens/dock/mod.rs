//! The right dock as a sheet and what its family of screens shares.
//!
//! `Panels` is the module's one dependency bundle: the services over the
//! active desktop, the shell's sheets and toasts, the navigator, the device's
//! settings and the dock's memory. The app builds one per connected desktop;
//! other screens open the dock with `present`.
mod localhost;
mod memory;
pub(crate) mod screen;

pub use memory::{DockMemory, PendingDelete, SearchState, TreeView};

use crate::services::checkout::PanelCalls;
use crate::services::editor::EditorService;
use crate::services::files::FilesService;
use crate::services::gallery::GalleryService;
use crate::services::skills::SkillsService;
use crate::services::source_control::SourceControlService;
use crate::services::Client;
use crate::shell::{FileLocation, Navigator, PanelRoute, Route, Shell};
use crate::store::Defaults;
use crate::theme::ThemeExt;
use crate::ui::{self, elevation::hairline_shadow, icon};
use gpui::{
    div, prelude::*, px, AnyView, App, Context, Entity, IntoElement, SharedString, WeakEntity,
    Window,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

/// The services and shell a right-dock screen works with.
pub struct Panels {
    pub calls: PanelCalls,
    pub files: FilesService,
    pub source_control: SourceControlService,
    pub editor: EditorService,
    pub gallery: GalleryService,
    pub skills: SkillsService,
    pub shell: Shell,
    pub defaults: Arc<dyn Defaults>,
    pub memory: Entity<DockMemory>,
    navigator: RefCell<Option<WeakEntity<Navigator>>>,
}

impl Panels {
    pub fn new(
        client: Client,
        shell: Shell,
        defaults: Arc<dyn Defaults>,
        cx: &mut App,
    ) -> Rc<Self> {
        let calls = PanelCalls::new(client);
        let memory = cx.new(|_| DockMemory::new(defaults.clone()));
        Rc::new(Self {
            files: FilesService::new(calls.clone()),
            source_control: SourceControlService::new(calls.clone()),
            editor: EditorService::new(calls.clone()),
            gallery: GalleryService::new(calls.clone()),
            skills: SkillsService::new(calls.clone()),
            calls,
            shell,
            defaults,
            memory,
            navigator: RefCell::default(),
        })
    }

    /// The navigator the pushed screens go on; set once it exists.
    pub fn set_navigator(&self, navigator: WeakEntity<Navigator>) {
        *self.navigator.borrow_mut() = Some(navigator);
    }

    /// Closes any sheet and pushes `route`.
    pub fn open(&self, route: PanelRoute, window: &mut Window, cx: &mut App) {
        self.dismiss(cx);
        if let Some(navigator) = self
            .navigator
            .borrow()
            .as_ref()
            .and_then(WeakEntity::upgrade)
        {
            navigator.update(cx, |navigator, cx| {
                navigator.push(Route::Panel(route), window, cx)
            });
        }
    }

    /// Whether `route` has a screen, so a control that opens it may be offered.
    pub fn can_open(&self, route: PanelRoute, window: &mut Window, cx: &mut App) -> bool {
        let navigator = self
            .navigator
            .borrow()
            .as_ref()
            .and_then(WeakEntity::upgrade);
        navigator
            .is_some_and(|n| n.update(cx, |n, cx| n.can_open(&Route::Panel(route), window, cx)))
    }

    /// Swaps the top screen for `route` (a renamed file reopens in place).
    pub fn replace_top(&self, route: PanelRoute, window: &mut Window, cx: &mut App) {
        if let Some(navigator) = self
            .navigator
            .borrow()
            .as_ref()
            .and_then(WeakEntity::upgrade)
        {
            navigator.update(cx, |navigator, cx| {
                navigator.replace_top(Route::Panel(route), window, cx)
            });
        }
    }

    pub fn open_file(&self, location: FileLocation, window: &mut Window, cx: &mut App) {
        self.open(PanelRoute::File(location), window, cx);
    }

    pub fn back(&self, cx: &mut App) {
        if let Some(navigator) = self
            .navigator
            .borrow()
            .as_ref()
            .and_then(WeakEntity::upgrade)
        {
            navigator.update(cx, |navigator, cx| navigator.pop(cx));
        }
    }

    pub fn present(&self, view: AnyView, tall: bool, cx: &mut App) {
        self.shell
            .sheets
            .update(cx, |sheets, cx| sheets.present(view, tall, cx));
    }

    pub fn dismiss(&self, cx: &mut App) {
        self.shell
            .sheets
            .update(cx, |sheets, cx| sheets.dismiss(cx));
    }

    pub fn toast(&self, title: impl Into<SharedString>, cx: &mut App) {
        let title = title.into();
        self.shell
            .toasts
            .update(cx, |toasts, cx| toasts.title(title, cx));
    }
}

/// The dock's panels (right-dock.tsx), in the desktop's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DockPanel {
    Files,
    Search,
    SourceControl,
    Localhost,
    Screen,
}

impl DockPanel {
    pub const ALL: [Self; 5] = [
        Self::Files,
        Self::Search,
        Self::SourceControl,
        Self::Localhost,
        Self::Screen,
    ];
    /// The last panel shown, like the desktop's right-dock store.
    pub const STORAGE_KEY: &'static str = "chro.dock.panel";

    pub fn key(self) -> &'static str {
        match self {
            Self::Files => "filetree",
            Self::Search => "search",
            Self::SourceControl => "source-control",
            Self::Localhost => "localhost",
            Self::Screen => "mac-screen",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Search => "Search files",
            Self::SourceControl => "Source Control",
            Self::Localhost => "Localhost preview",
            Self::Screen => "Mac screen",
        }
    }

    /// The selected glyph is drawn at stroke 2, the others at 1.5.
    fn icon(self, selected: bool) -> &'static str {
        match (self, selected) {
            (Self::Localhost, _) => "globe",
            (Self::Screen, _) => "monitor",
            (Self::Files, true) => "folder-tree",
            (Self::Files, false) => "folder-tree-sw1_5",
            (Self::Search, true) => "search",
            (Self::Search, false) => "search-sw1_5",
            (Self::SourceControl, true) => "git-branch",
            (Self::SourceControl, false) => "git-branch-sw1_5",
        }
    }
}

/// What the dock opens on: a project's main checkout or a session's
/// worktree, an optional panel, and a path for Files to reveal.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DockContext {
    pub project_id: String,
    pub session_id: Option<String>,
    pub panel: Option<DockPanel>,
    /// A path (relative to the checkout root) the Files panel expands to and selects.
    pub reveal_path: Option<String>,
}

impl DockContext {
    pub fn new(
        project_id: impl Into<String>,
        session_id: Option<String>,
        panel: Option<DockPanel>,
    ) -> Self {
        Self {
            project_id: project_id.into(),
            session_id,
            panel,
            reveal_path: None,
        }
    }
}

/// Presents the dock as a tall sheet. Opening on a panel selects it;
/// otherwise the last panel shown comes back.
pub fn present(panels: &Rc<Panels>, context: DockContext, cx: &mut App) {
    let view: AnyView = cx
        .new(|cx| DockSheet::new(panels.clone(), context, cx))
        .into();
    panels.present(view, true, cx);
}

/// The screen of a `PanelRoute` this module owns; `None` for the routes
/// another module builds (release notes).
pub fn screen(route: &PanelRoute, panels: &Rc<Panels>, cx: &mut App) -> Option<AnyView> {
    let panels = panels.clone();
    Some(match route.clone() {
        PanelRoute::Diff { session_id, path } => cx
            .new(|cx| crate::screens::diff::DiffScreen::new(panels, session_id, path, cx))
            .into(),
        PanelRoute::File(location) => crate::screens::editor::file_screen(panels, location, cx),
        PanelRoute::Gallery {
            project_id,
            session_id,
        } => cx
            .new(|cx| {
                crate::screens::gallery::GalleryScreen::new(panels, project_id, session_id, cx)
            })
            .into(),
        PanelRoute::Skills { project_id } => cx
            .new(|cx| crate::screens::skills::SkillsScreen::new(panels, project_id, cx))
            .into(),
        PanelRoute::Skill { project_id, id } => cx
            .new(|cx| {
                crate::screens::skills::document::SkillDocumentScreen::new(
                    panels, project_id, id, cx,
                )
            })
            .into(),
        PanelRoute::MacScreen => cx.new(|cx| screen::Viewer::new(panels, cx)).into(),
        PanelRoute::ReleaseNotes => return None,
    })
}

/// The right dock as a sheet: the panel switcher, Done, and the panel.
pub struct DockSheet {
    panels: Rc<Panels>,
    context: DockContext,
    selection: DockPanel,
    files: Option<AnyView>,
    search: Option<AnyView>,
    source_control: Option<AnyView>,
    localhost: Option<AnyView>,
    screen: Option<AnyView>,
}

impl DockSheet {
    pub fn new(panels: Rc<Panels>, context: DockContext, _cx: &mut Context<Self>) -> Self {
        let stored = panels
            .defaults
            .string(DockPanel::STORAGE_KEY)
            .and_then(|key| DockPanel::from_key(&key));
        let selection = context.panel.or(stored).unwrap_or(DockPanel::SourceControl);
        if context.panel.is_some() {
            panels
                .defaults
                .set_string(DockPanel::STORAGE_KEY, Some(selection.key()));
        }
        Self {
            panels,
            context,
            selection,
            files: None,
            search: None,
            source_control: None,
            localhost: None,
            screen: None,
        }
    }

    pub fn selection(&self) -> DockPanel {
        self.selection
    }

    fn select(&mut self, panel: DockPanel, cx: &mut Context<Self>) {
        if panel != DockPanel::Localhost {
            self.localhost = None;
        }
        self.selection = panel;
        self.panels
            .defaults
            .set_string(DockPanel::STORAGE_KEY, Some(panel.key()));
        cx.notify();
    }

    fn panel_view(&mut self, cx: &mut Context<Self>) -> AnyView {
        let (panels, context) = (self.panels.clone(), self.context.clone());
        let slot = match self.selection {
            DockPanel::Screen => &mut self.screen,
            DockPanel::Localhost => &mut self.localhost,
            DockPanel::Files => &mut self.files,
            DockPanel::Search => &mut self.search,
            DockPanel::SourceControl => &mut self.source_control,
        };
        slot.get_or_insert_with(|| match self.selection {
            DockPanel::Screen => cx.new(|_| screen::Entry(panels)).into(),
            DockPanel::Localhost => cx
                .new(|cx| localhost::Preview::new(panels.calls.client().clone(), cx))
                .into(),
            DockPanel::Files => cx
                .new(|cx| crate::screens::files::FilesPanel::new(panels, context, cx))
                .into(),
            DockPanel::Search => cx
                .new(|cx| crate::screens::files::SearchPanel::new(panels, context, cx))
                .into(),
            DockPanel::SourceControl => cx
                .new(|cx| {
                    crate::screens::source_control::SourceControlPanel::new(panels, context, cx)
                })
                .into(),
        })
        .clone()
    }

    /// `.segc`: the pill-shaped icon switcher of the dock's panels.
    fn switcher(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let shadow = hairline_shadow(cx);
        let mut border = p.border;
        border.a *= 0.5;
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(4.))
            .h(px(44.))
            .rounded_full()
            .bg(p.muted)
            .children(DockPanel::ALL.into_iter().map(|panel| {
                let selected = panel == self.selection;
                div()
                    .id(SharedString::from(format!("dock-{}", panel.key())))
                    .w(px(44.))
                    .h(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .when(selected, |tab| {
                        tab.bg(p.bg)
                            .shadow(shadow.clone())
                            .border_1()
                            .border_color(border)
                    })
                    .child(icon(
                        panel.icon(selected),
                        18.,
                        if selected { p.fg } else { p.t300 },
                    ))
                    .on_click(cx.listener(move |sheet, _, _, cx| sheet.select(panel, cx)))
            }))
    }
}

impl Render for DockSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = cx.palette().clone();
        let panel = self.panel_view(cx);
        let panels = self.panels.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .min_h(px(48.))
                    .pl(px(10.))
                    .pr(px(8.))
                    .pt(px(2.))
                    .pb(px(6.))
                    .child(self.switcher(cx))
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("dock-done")
                            .min_h(px(44.))
                            .px(px(10.))
                            .flex()
                            .items_center()
                            .text_style(ui::text::DONE)
                            .text_color(p.primary)
                            .active(|s| s.opacity(0.6))
                            .child("Done")
                            .on_click(move |_, _, cx| panels.dismiss(cx)),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().child(panel))
    }
}

use crate::theme::TextStyled;

/// `SheetHint`: a centred tertiary line in place of a list.
pub fn sheet_hint(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    div()
        .w_full()
        .px(px(16.))
        .py(px(14.))
        .flex()
        .justify_center()
        .text_center()
        .text_style(ui::text::HINT)
        .text_color(p.t300)
        .child(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panels_keep_the_desktops_storage_keys() {
        for panel in DockPanel::ALL {
            assert_eq!(DockPanel::from_key(panel.key()), Some(panel));
        }
        assert_eq!(DockPanel::from_key("mac-screen"), Some(DockPanel::Screen));
        assert_eq!(DockPanel::from_key("filetree"), Some(DockPanel::Files));
        assert_eq!(DockPanel::from_key("other"), None);
    }
}
