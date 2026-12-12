use super::*;
use crate::directory_tree::{self as tree, Address};
use crate::services::DirectorySnapshot;

#[derive(Default)]
pub(super) struct ProjectMapState {
    pub tree: tree::ProjectTree,
    focused: Option<TaskId>,
}
#[derive(Default)]
pub(super) struct DirectoryUiState {
    pub projects: HashMap<backend_protocol::ProjectId, ProjectMapState>,
    subscriptions: DirectorySubscriptions,
    pub snapshot: DirectorySnapshot,
    pub scrolled: RefCell<HashMap<backend_protocol::ProjectId, TaskId>>,
    pub file_toggle_focus: RefCell<HashMap<backend_protocol::ProjectId, FocusHandle>>,
    pub row_focus: RefCell<HashMap<(backend_protocol::ProjectId, String), FocusHandle>>,
    drag_origin: Rc<Cell<Option<Point<Pixels>>>>,
    dragging: Rc<RefCell<Option<(backend_protocol::ProjectId, String)>>>,
}
/// Directory followers depend on the sidebar projection, not pointer frames.
#[derive(Default)]
struct DirectorySubscriptions(Cell<Option<(u64, bool)>>);
impl DirectorySubscriptions {
    fn sync(&self, inputs: (u64, bool), publish: impl FnOnce()) {
        if self.0.replace(Some(inputs)) != Some(inputs) {
            publish();
        }
    }
}

/// Width of a file row's disclosure slot.
const MAP_DISCLOSURE: f32 = 20.0;
/// Indent per level of a project's file tree.
const MAP_DEPTH_STEP: f32 = 16.0;

/// Where a file row of the project's tree starts: a top-level entry centers
/// its disclosure on the leading column, like the project's sessions.
fn map_row_indent(depth: usize) -> f32 {
    super::render::sidebar_lead_x(0)
        + (super::render::SIDEBAR_LEAD - MAP_DISCLOSURE) / 2.0
        + depth as f32 * MAP_DEPTH_STEP
}

#[cfg(test)]
mod subscription_tests {
    use super::*;
    #[test]
    fn unchanged_sidebar_never_rederives_directory_subscriptions_on_input() {
        let subscriptions = DirectorySubscriptions::default();
        let derivations = Cell::new(0);
        let publish = || derivations.set(derivations.get() + 1);
        for _ in 0..360 {
            subscriptions.sync((7, false), publish);
        }
        assert_eq!(
            derivations.get(),
            1,
            "pointer frames must not clone and regroup the task feed"
        );
        subscriptions.sync((8, false), publish);
        subscriptions.sync((8, false), publish);
        subscriptions.sync((7, false), publish);
        assert_eq!(
            derivations.get(),
            3,
            "including returning to an earlier projection"
        );
        subscriptions.sync((7, true), publish);
        assert_eq!(
            derivations.get(),
            4,
            "collapsing the dock stops followers immediately"
        );
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MapRow {
    Loading,
    Overflow,
    Entry {
        path: String,
        label: String,
        directory: bool,
        depth: usize,
        expanded: bool,
        selected: bool,
        focused: bool,
        activity: Option<bool>,
    },
}

impl ChroShell {
    pub(super) fn toggle_project_files(
        &mut self,
        project: backend_protocol::ProjectId,
        cx: &mut Context<Self>,
    ) {
        let state = self.directories.projects.entry(project).or_default();
        state.tree.toggle_files();
        state.focused = None;
        self.directories.drag_origin.set(None);
        self.directories.dragging.borrow_mut().take();
        self.directories.scrolled.borrow_mut().remove(&project);
        self.collapsed_projects.remove(&project);
        self.sync_directory_ui(cx);
        cx.notify();
    }
    /// Projects whose section is on screen in the Projects band, whether it
    /// lists sessions or files.
    fn listed_map_projects(&self, cx: &App) -> HashSet<backend_protocol::ProjectId> {
        let show_projects = !self.workspace.chrome.left_dock.collapsed
            && crate::session_grouping::read_group_mode(&self.draft_ui_state)
                == crate::session_grouping::SessionGroupMode::Project
            && !crate::session_preferences::collapsed_sections(&self.draft_ui_state)
                .contains(&crate::session_preferences::SidebarSection::Projects);
        if !show_projects {
            return HashSet::new();
        }
        self.sidebar_project_groups(cx)
            .into_iter()
            .map(|group| group.id)
            .collect()
    }
    fn visible_map_projects(&self, cx: &App) -> HashSet<backend_protocol::ProjectId> {
        let listed = self.listed_map_projects(cx);
        self.directories
            .projects
            .iter()
            .filter(|(id, state)| {
                state.tree.shows_files
                    && listed.contains(id)
                    && !self.collapsed_projects.contains(id)
            })
            .map(|(id, _)| *id)
            .collect()
    }
    pub(super) fn sync_directory_requests(&self, cx: &App) {
        let inputs = (
            self.sidebar_rows_fingerprint(cx),
            self.workspace.chrome.left_dock.collapsed,
        );
        self.directories.subscriptions.sync(inputs, || {
            self.api.sync_directories(self.visible_map_projects(cx));
        });
    }
    pub(super) fn sync_directory_ui(&mut self, cx: &App) {
        self.directories.snapshot = self.api.directory_snapshot();
        for project in self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .filter(|project| !project.is_general)
        {
            self.directories.projects.entry(project.id).or_default();
        }
        let listed = self.listed_map_projects(cx);
        let visible = self.visible_map_projects(cx);
        // Every visible session, pinned ones included: the tree files
        // addresses and marks activity for all of them, archived ones for none.
        let tasks = self.sidebar_visible_tasks(cx);
        let focused = self
            .workspace
            .layout
            .active_tab()
            .and_then(|tab| self.task_id_for_tab(tab.id))
            .and_then(|id| tasks.iter().find(|task| task.id == id));
        for (project, state) in &mut self.directories.projects {
            if listed.contains(project) {
                state.tree.reveal_homed_directories(
                    tasks
                        .iter()
                        .filter(|task| task.project_id == *project)
                        .filter_map(|task| task.home_dir.as_deref()),
                );
            }
            if !visible.contains(project) {
                state.focused = None;
                self.directories.scrolled.borrow_mut().remove(project);
                continue;
            }
            let task = focused.filter(|task| task.project_id == *project);
            if state.focused != task.map(|task| task.id) {
                self.directories.scrolled.borrow_mut().remove(project);
            }
            tree::reveal_focus(
                &mut state.focused,
                task.map(|task| task.id),
                task.and_then(|task| task.home_dir.as_deref())
                    .filter(|path| !path.is_empty()),
                &mut state.tree,
            );
        }
        self.sync_directory_requests(cx);
    }
    pub(super) fn project_map_rows(
        &self,
        project: backend_protocol::ProjectId,
        cx: &App,
    ) -> Vec<MapRow> {
        let Some(listing) = self.directories.snapshot.trees.get(&project) else {
            return vec![MapRow::Loading];
        };
        let Some(state) = self.directories.projects.get(&project) else {
            return Vec::new();
        };
        let tasks = self.sidebar_visible_tasks(cx);
        let tasks = tasks.iter().filter(|task| task.project_id == project);
        let addresses = tasks
            .clone()
            .filter_map(|task| {
                let activity = self.session_activity(task, cx);
                task.home_dir.as_ref().map(|path| Address {
                    path: path.clone(),
                    updated_at: task.updated_at.timestamp_millis(),
                    running: activity.is_busy(),
                    awaiting: activity.needs_input(),
                })
            })
            .collect::<Vec<_>>();
        let sort = match crate::session_preferences::read_sort_mode(&self.draft_ui_state) {
            crate::session_preferences::ProjectSortMode::NameAsc => tree::Sort::NameAsc,
            crate::session_preferences::ProjectSortMode::NameDesc => tree::Sort::NameDesc,
            crate::session_preferences::ProjectSortMode::Recent => tree::Sort::Recent,
        };
        let active = self
            .workspace
            .layout
            .active_tab()
            .and_then(|tab| self.task_id_for_tab(tab.id));
        let focused = tasks
            .clone()
            .find(|task| Some(task.id) == active)
            .and_then(|task| task.home_dir.as_deref());
        let rows = tree::rows(
            &listing.index,
            &addresses,
            sort,
            &state.tree.expanded,
            focused,
        );
        listing
            .overflowed
            .then_some(MapRow::Overflow)
            .into_iter()
            .chain(rows.into_iter().map(|row| MapRow::Entry {
                path: row.path,
                label: row.label,
                directory: row.directory,
                depth: row.depth,
                expanded: row.expanded,
                selected: false,
                focused: row.focused,
                activity: row.activity,
            }))
            .collect()
    }
    pub(super) fn activate_map_row(
        &mut self,
        project: backend_protocol::ProjectId,
        path: String,
        directory: bool,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        match tree::row_activation(
            directory,
            modifiers.control || modifiers.platform,
            modifiers.alt || modifiers.shift,
        ) {
            Some(tree::RowActivation::ToggleDirectory) => {
                let state = self.directories.projects.entry(project).or_default();
                state.tree.toggle_directory(&path);
            }
            Some(tree::RowActivation::OpenFile) => self.open_directory_file(project, path, cx),
            None => {}
        }
        cx.notify();
    }
    pub(super) fn open_directory_file(
        &mut self,
        project: backend_protocol::ProjectId,
        path: String,
        cx: &mut Context<Self>,
    ) {
        if !self
            .session_ui
            .open_project_tabs
            .iter()
            .any(|p| p.id == project.to_string())
        {
            return;
        }
        if self
            .workspace
            .active_project()
            .and_then(|active| active.server_project_id)
            != Some(project)
        {
            self.open_project(project, cx);
        }
        self.open_workspace_file(backend_protocol::WorkspaceScope::Project(project), path, cx);
    }
    pub(super) fn map_row(
        &self,
        project: backend_protocol::ProjectId,
        row: &MapRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let MapRow::Entry {
            path,
            label,
            directory,
            depth,
            expanded,
            selected,
            focused,
            activity,
        } = row
        else {
            return div()
                .h(px(super::render::SIDEBAR_ROW_HEIGHT))
                .flex()
                .items_center()
                .pl(px(super::render::SIDEBAR_LABEL_X))
                .text_size(px(12.0))
                .text_color(p::muted())
                .child(self.text(if matches!(row, MapRow::Loading) {
                    T::LoadingMessage
                } else {
                    T::MapTooManyFiles
                }))
                .into_any_element();
        };
        let focus = self
            .directories
            .row_focus
            .borrow_mut()
            .entry((project, path.clone()))
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let action_path = path.clone();
        let start_origin = self.directories.drag_origin.clone();
        let end_origin = start_origin.clone();
        let dragging = self.directories.dragging.clone();
        let dragging_source = dragging.clone();
        let dragged_path = path.clone();
        let end_dragging = dragging.clone();
        let is_dragging = dragging
            .borrow()
            .as_ref()
            .is_some_and(|(id, source)| *id == project && source == path);
        let directory = *directory;
        let drag = FileTreeDrag {
            entries: vec![(path.clone(), directory)],
            reference_only: true,
            scope: backend_protocol::WorkspaceScope::Project(project),
            relative_path: path.clone(),
            name: label.clone(),
            is_directory: directory,
            position: Point::default(),
        };
        super::right_dock::tree_row_base(
            SharedString::from(format!("map-{project}-{path}")),
            map_row_indent(*depth),
            *selected,
        )
        .track_focus(&focus)
        .tab_index(0)
        .relative()
        .when(*focused && !selected, |row| {
            // An overlay, not the row's own border, so the mark costs no layout.
            row.text_color(p::text()).child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(p::primary_alpha(0.6)),
            )
        })
        .on_click(
            cx.surface_listener(move |shell, event: &ClickEvent, _window, cx| {
                if event.standard_click() {
                    shell.activate_map_row(
                        project,
                        action_path.clone(),
                        directory,
                        event.modifiers(),
                        cx,
                    );
                }
            }),
        )
        .when(is_dragging, |row| row.opacity(0.5))
        .on_mouse_down(MouseButton::Left, move |event, _, _| {
            start_origin.set(Some(event.position))
        })
        .child(
            // Capture small moves before the shared drag handler starts.
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let origin = end_origin.clone();
                    let move_origin = origin.clone();
                    let dragging = end_dragging.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, phase, window, _| {
                        if phase == gpui::DispatchPhase::Capture {
                            origin.set(None);
                            if dragging.borrow_mut().take().is_some() {
                                window.refresh();
                            }
                        }
                    });
                    let origin = move_origin;
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == gpui::DispatchPhase::Capture
                            && event.pressed_button == Some(MouseButton::Left)
                            && origin
                                .get()
                                .is_some_and(|start| (event.position - start).magnitude() < 5.0)
                        {
                            cx.stop_propagation();
                        }
                    });
                },
            )
            .absolute()
            .size(px(0.0)),
        )
        .on_drag(drag, move |drag: &FileTreeDrag, position, window, cx| {
            *dragging_source.borrow_mut() = Some((project, dragged_path.clone()));
            window.refresh();
            let mut preview = drag.clone();
            preview.position = position;
            cx.new(|_| preview)
        })
        .child(
            div()
                .size(px(MAP_DISCLOSURE))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .when(directory, |slot| {
                    slot.child(crate::icons::disclosure_chevron(
                        *expanded,
                        14.0,
                        p::muted(),
                        crate::motion::Motion::new(150, crate::motion::tailwind_ease_out),
                    ))
                }),
        )
        .child(icon(
            if directory { "folder" } else { "file-text" },
            14.0,
            p::muted(),
        ))
        .child(
            div()
                .ml(px(6.0))
                .flex_1()
                .min_w_0()
                .ellipsize()
                .child(label.clone()),
        )
        .when_some(*activity, |row, awaiting| {
            row.child(self.session_activity_indicator(awaiting))
        })
        .into_any_element()
    }
    pub(super) fn session_activity_indicator(&self, awaiting: bool) -> AnyElement {
        if awaiting {
            icon("pause", 14.0, p::blue()).into_any_element()
        } else {
            crate::icons::spinner(14.0, p::blue()).into_any_element()
        }
    }
}
