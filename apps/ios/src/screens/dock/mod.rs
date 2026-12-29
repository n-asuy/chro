//! The right dock as a sheet and what its family of screens shares.
//!
//! `Panels` is the module's one dependency bundle: the services over the
//! active desktop, the shell's sheets and toasts, the navigator, the device's
//! settings and the dock's memory. The app builds one per connected desktop;
//! other screens open the dock with `present`.
mod localhost;
mod memory;
mod remote_browser;
pub(crate) mod screen;

pub use memory::{DockMemory, PendingDelete, SearchState, TreeView};

use crate::screens::source_control::{ChangeScope, PanelAction, SourceControlPanel};
use crate::services::checkout::PanelCalls;
use crate::services::editor::EditorService;
use crate::services::files::FilesService;
use crate::services::gallery::GalleryService;
use crate::services::skills::SkillsService;
use crate::services::source_control::change_tree::Mode;
use crate::services::source_control::SourceControlService;
use crate::services::Client;
use crate::shell::{FileLocation, Navigator, PanelRoute, Route, Shell};
use crate::store::Defaults;
use crate::theme::ThemeExt;
use crate::ui::menu::MenuChoice;
use crate::ui::segmented::{segmented, Segment};
use crate::ui::{self, elevation::glass, icon};
use gpui::{
    div, prelude::*, px, AnyView, App, Context, Entity, EntityId, IntoElement, SharedString,
    WeakEntity, Window,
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

    fn navigator(&self) -> Option<Entity<Navigator>> {
        self.navigator
            .borrow()
            .as_ref()
            .and_then(WeakEntity::upgrade)
    }

    /// Closes any sheet and pushes `route`.
    pub fn open(&self, route: PanelRoute, window: &mut Window, cx: &mut App) {
        self.dismiss(cx);
        if let Some(navigator) = self.navigator() {
            navigator.update(cx, |navigator, cx| {
                navigator.push(Route::Panel(route), window, cx)
            });
        }
    }

    /// Whether `route` has a screen, so a control that opens it may be offered.
    pub fn can_open(&self, route: PanelRoute, window: &mut Window, cx: &mut App) -> bool {
        self.navigator()
            .is_some_and(|n| n.update(cx, |n, cx| n.can_open(&Route::Panel(route), window, cx)))
    }

    /// Swaps the top screen for `route` (a renamed file reopens in place).
    pub fn replace_top(&self, route: PanelRoute, window: &mut Window, cx: &mut App) {
        if let Some(navigator) = self.navigator() {
            navigator.update(cx, |navigator, cx| {
                navigator.replace_top(Route::Panel(route), window, cx)
            });
        }
    }

    /// Whether `view` is the top screen with no sheet over it.
    pub(crate) fn shows(&self, view: EntityId, cx: &App) -> bool {
        self.navigator().is_some_and(|navigator| {
            navigator
                .read(cx)
                .top_view()
                .is_some_and(|top| top.entity_id() == view)
        }) && !self.shell.sheets.read(cx).is_presented()
    }

    /// Runs `changed` on a screen whenever a screen is pushed or popped or a
    /// sheet comes or goes, so it can stop work the moment it is covered.
    pub(crate) fn observe_cover<V: 'static>(
        &self,
        cx: &mut Context<V>,
        changed: impl Fn(&mut V, &mut Context<V>) + Clone + 'static,
    ) {
        let on_sheets = changed.clone();
        cx.observe(&self.shell.sheets, move |view, _, cx| on_sheets(view, cx))
            .detach();
        if let Some(navigator) = self.navigator() {
            cx.observe(&navigator, move |view, _, cx| changed(view, cx))
                .detach();
        }
    }

    pub fn open_file(&self, location: FileLocation, window: &mut Window, cx: &mut App) {
        self.open(PanelRoute::File(location), window, cx);
    }

    pub fn back(&self, cx: &mut App) {
        if let Some(navigator) = self.navigator() {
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

    /// The panels the switcher shows; the others are in the "…".
    pub const SWITCHED: [Self; 3] = [Self::Files, Self::Search, Self::SourceControl];

    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Search => "Search",
            Self::SourceControl => "Source Control",
            Self::Localhost => "Localhost preview",
            Self::Screen => "Mac screen",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Localhost => "globe",
            Self::Screen => "monitor",
            Self::Files => "folder-tree",
            Self::Search => "search",
            Self::SourceControl => "git-branch",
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
        PanelRoute::LocalhostBrowser { port, path } => cx
            .new(|cx| remote_browser::RemoteBrowser::new(panels, port, path, cx))
            .into(),
        PanelRoute::ReleaseNotes => return None,
    })
}

/// The right dock as a sheet: the panel switcher, the "…", and the panel.
pub struct DockSheet {
    panels: Rc<Panels>,
    context: DockContext,
    selection: DockPanel,
    files: Option<AnyView>,
    search: Option<AnyView>,
    source_control: Option<Entity<SourceControlPanel>>,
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
            DockPanel::SourceControl => {
                return self
                    .source_control
                    .get_or_insert_with(|| {
                        cx.new(|cx| SourceControlPanel::new(panels, context, cx))
                    })
                    .clone()
                    .into();
            }
        };
        slot.get_or_insert_with(|| match self.selection {
            DockPanel::Screen => cx.new(|_| screen::Entry(panels)).into(),
            DockPanel::Localhost => cx.new(|cx| localhost::Servers::new(panels, cx)).into(),
            DockPanel::Files => cx
                .new(|cx| crate::screens::files::FilesPanel::new(panels, context, cx))
                .into(),
            DockPanel::Search => cx
                .new(|cx| crate::screens::files::SearchPanel::new(panels, context, cx))
                .into(),
            DockPanel::SourceControl => unreachable!("kept in its own slot"),
        })
        .clone()
    }

    /// The "…" sheet: the panels the switcher leaves out, and the shown
    /// panel's own actions. Choosing one brings this sheet back.
    fn show_menu(&mut self, cx: &mut Context<Self>) {
        let actions = self
            .source_control
            .as_ref()
            .filter(|_| self.selection == DockPanel::SourceControl)
            .map(|panel| panel.read(cx).menu(cx))
            .unwrap_or_default();
        let (dock, selection) = (cx.entity(), self.selection);
        let view: AnyView = cx
            .new(|_| DockMenu {
                dock,
                selection,
                actions,
            })
            .into();
        self.panels.present(view, false, cx);
    }
}

impl Render for DockSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self.panel_view(cx);
        let dock = cx.entity().downgrade();
        let switcher = segmented(
            "dock-panel",
            self.selection,
            DockPanel::SWITCHED
                .into_iter()
                .map(|panel| Segment::new(panel, panel.label()))
                .collect(),
            move |panel, _, cx| {
                dock.update(cx, |dock, cx| dock.select(panel, cx)).ok();
            },
            cx,
        )
        .flex_1()
        .text_size(px(12.5));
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
                    .px(px(12.))
                    .pb(px(10.))
                    .child(switcher)
                    .child(
                        glass(div(), cx)
                            .id("dock-more")
                            .flex_none()
                            .size(px(36.))
                            .rounded(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .active(|s| s.opacity(0.6))
                            .child(icon("ellipsis", 19., cx.palette().fg))
                            .on_click(cx.listener(|this, _, _, cx| this.show_menu(cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().w_full().child(panel))
    }
}

/// The dock's "…" sheet.
struct DockMenu {
    dock: Entity<DockSheet>,
    selection: DockPanel,
    actions: Vec<PanelAction>,
}

impl DockMenu {
    /// Brings the dock back, then runs `act` on it.
    fn choice(
        &self,
        choice: MenuChoice,
        act: impl Fn(&mut DockSheet, &mut Window, &mut Context<DockSheet>) + 'static,
    ) -> gpui::AnyElement {
        let dock = self.dock.clone();
        choice
            .on_click(move |_, window, cx| {
                let panels = dock.read(cx).panels.clone();
                panels.present(dock.clone().into(), true, cx);
                dock.update(cx, |dock, cx| act(dock, window, cx));
            })
            .into_any_element()
    }
}

/// How the "…" shows a panel action: id, title, glyph, value, enabled, checked.
type ActionRow = (
    &'static str,
    &'static str,
    &'static str,
    Option<String>,
    bool,
    bool,
);

fn action_row(action: PanelAction) -> ActionRow {
    match action {
        PanelAction::Scope(ChangeScope::All, on) => (
            "dock-menu-all",
            "All changes",
            "git-compare-arrows",
            None,
            true,
            on,
        ),
        PanelAction::Scope(ChangeScope::Uncommitted, on) => (
            "dock-menu-uncommitted",
            "Uncommitted",
            "file-pen",
            None,
            true,
            on,
        ),
        PanelAction::ViewAll(can) => (
            "dock-menu-diff",
            "View all changes",
            "file-diff",
            None,
            can,
            false,
        ),
        PanelAction::Push(count, can) => (
            "dock-menu-push",
            "Push",
            "upload",
            Some(count.to_string()),
            can,
            false,
        ),
        PanelAction::Pull(count, can) => (
            "dock-menu-pull",
            "Pull",
            "download",
            Some(count.to_string()),
            can,
            false,
        ),
        PanelAction::Refresh(can) => (
            "dock-menu-refresh",
            "Refresh",
            "refresh-cw",
            None,
            can,
            false,
        ),
        PanelAction::ViewMode(Mode::List) => (
            "dock-menu-tree",
            "Show as tree",
            "list-tree",
            None,
            true,
            false,
        ),
        PanelAction::ViewMode(Mode::Tree) => {
            ("dock-menu-list", "Show as list", "list", None, true, false)
        }
    }
}

impl Render for DockMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let back = {
            let dock = self.dock.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                let panels = dock.read(cx).panels.clone();
                panels.present(dock.clone().into(), true, cx);
            }
        };
        let mut rows: Vec<gpui::AnyElement> = self
            .actions
            .iter()
            .map(|&action| {
                let (id, title, glyph, value, enabled, checked) = action_row(action);
                let mut choice = MenuChoice::new(id, title)
                    .icon(glyph)
                    .enabled(enabled)
                    .checked(checked);
                if let Some(value) = value {
                    choice = choice.value(value);
                }
                self.choice(choice, move |dock, window, cx| {
                    if let Some(panel) = dock.source_control.clone() {
                        SourceControlPanel::act(&panel, action, window, cx);
                    }
                })
            })
            .collect();
        for panel in [DockPanel::Localhost, DockPanel::Screen] {
            rows.push(
                self.choice(
                    MenuChoice::new(
                        SharedString::from(format!("dock-menu-{}", panel.key())),
                        panel.label(),
                    )
                    .icon(panel.icon())
                    .checked(self.selection == panel),
                    move |dock, _, cx| dock.select(panel, cx),
                ),
            );
        }
        div()
            .line_height(gpui::relative(ui::menu::NATURAL_LINE_HEIGHT))
            .flex()
            .flex_col()
            .child(ui::sheet_header(self.selection.label(), back, cx))
            .child(ui::menu::menu(rows))
    }
}

use crate::theme::TextStyled;

/// `SheetHint`: a centred tertiary line in place of a list.
pub fn sheet_hint(text: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let p = cx.palette();
    // A block, not a flex row: a row would keep the text on one line.
    div()
        .w_full()
        .px(px(16.))
        .py(px(14.))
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
