use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use super::render::{EllipsizeExt, TooltipExt};
use super::*;
use crate::relation_connector::{
    connector_path, ConnectorOp, DelegationTree, RailGeometry, TreeRow,
};
use crate::session_preferences::{ProjectSortMode, SidebarSection};
use crate::session_relations::{list_relations, ListRelation, ListRelations};
use crate::session_rows::{
    build_session_rows, SessionListRow, SessionNesting, SessionRowsOptions, SessionTreeRank,
};
use crate::shell::render::{
    sidebar_empty_label, sidebar_lead_x, sidebar_loading_row, SIDEBAR_INSET_X, SIDEBAR_LEAD,
    SIDEBAR_ROW_GAP,
};
use crate::sidebar_view::SidebarMatches;

pub(super) struct SidebarSearch {
    pub(super) input: Entity<TextInput>,
    pub(super) open: bool,
    opened_at: Option<Tick>,
    selected: Option<TaskId>,
    reveal: Cell<bool>,
    results: RefCell<Option<SidebarMatches>>,
}

impl SidebarSearch {
    pub(super) fn new(cx: &mut Context<ChroShell>) -> Self {
        let input =
            crate::input_chrome::build_text_input(cx, Locale::En.original_text(T::SidebarSearch));
        let shell = cx.weak_entity();
        let submit = shell.clone();
        input.update(cx, |input, _| {
            input.set_on_change(move |_, _, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.sidebar_search.selected = None;
                    shell.sidebar_search.reveal.set(true);
                    shell.notify_region(regions::Region::Sidebar, cx);
                });
            });
            input.set_on_submit(move |_, _, cx| {
                // Opening a tab can synchronously reconcile the sidebar.
                // Release TextInput's update lease before changing routes.
                let submit = submit.clone();
                cx.defer(move |cx| {
                    let _ = submit.update(cx, |shell, cx| {
                        let rows = shell.sidebar_rows_cached(cx);
                        let targets = shell.sidebar_search_targets();
                        let selected = targets
                            .iter()
                            .find(|(_, id)| shell.sidebar_search.selected == Some(*id))
                            .or(targets.first());
                        if let Some(SidebarRow::Session { task, .. }) =
                            selected.and_then(|(index, _)| rows.get(*index))
                        {
                            shell.open_session(task.id, task.title.clone(), cx);
                        }
                    });
                });
            });
        });
        Self {
            input,
            open: false,
            opened_at: None,
            selected: None,
            reveal: Cell::default(),
            results: RefCell::default(),
        }
    }
}

pub(super) const SIDEBAR_LIST_OVERDRAW: f32 = 256.0;

const CONNECTOR_BEND_RADIUS: f32 = 6.0;
const CONNECTOR_STROKE: f32 = 1.5;
/// Space left between a delegation line and the 16px marker it leaves or
/// reaches.
const CONNECTOR_MARKER_GAP: f32 = 3.0;
const CONNECTOR_MARKER_HALF: f32 = 8.0;
const RELATION_MARK_WIDTH: f32 = 3.0;
const RELATION_MARK_HEIGHT: f32 = 12.0;
/// Where a related session's mark starts, in the left gutter of the panel's
/// rows.
const RELATION_MARK_X: f32 = 1.5;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum SidebarTaskOrigin {
    Chats,
    Project(backend_protocol::ProjectId),
}

/// A session list that folds to a short preview when it is long.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum SidebarFoldKey {
    Project(backend_protocol::ProjectId),
    Chats,
}

/// The session list before it becomes rows. See [`ChroShell::session_list`].
pub(super) struct SessionList {
    /// Pinned sessions, in pin order.
    pub(super) pinned: Vec<backend_protocol::Task>,
    pub(super) body: SessionListBody,
}

/// The unpinned sessions, grouped as the customize menu says.
pub(super) enum SessionListBody {
    /// Grouped by project: every open project, then the general chats.
    Projects {
        projects: Vec<SidebarProjectGroup>,
        chats: Vec<backend_protocol::Task>,
    },
    /// Grouped by status, date or environment; one unnamed group when
    /// ungrouped.
    Groups(Vec<SidebarSessionGroup>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum SidebarEmptyKey {
    Project(backend_protocol::ProjectId),
    Section(SidebarSection),
    SessionsUnavailable,
    /// The customize menu's filters keep no session.
    NoMatches,
}

/// A lightweight, stable-identity row in the virtualized left dock.
///
/// Task and group payloads are refreshed with the snapshot, while equality
/// intentionally follows structural identity. A title, timestamp, summary, or
/// activity indicator can therefore repaint without discarding measured row
/// geometry or moving the reader's scroll anchor.
#[derive(Clone, Debug)]
pub(super) enum SidebarRow {
    Section {
        section: SidebarSection,
        collapsed: bool,
        /// Direct children hidden by a collapse: projects in Projects, sessions
        /// in Pinned and Chats, groups in Sessions.
        count: usize,
    },
    ProjectHeader {
        group: SidebarProjectGroup,
        collapsed: bool,
    },
    SessionGroupHeader {
        group: SidebarSessionGroup,
        collapsed: bool,
    },
    Session {
        task: Box<backend_protocol::Task>,
        origin: Option<SidebarTaskOrigin>,
        pinned: bool,
        /// The row shows a line under its title. It changes the row's
        /// height, so it is part of the row's identity.
        subline: bool,
        nesting: SessionNesting,
        /// How many sessions this one delegated are running right now.
        running_delegations: usize,
    },
    /// The unfold control under a long session list.
    SessionFold {
        key: SidebarFoldKey,
        hidden_count: usize,
        unfolded: bool,
    },
    Empty(SidebarEmptyKey),
    DirectoryMap {
        project_id: backend_protocol::ProjectId,
        row: directory_map::MapRow,
    },
    Search,
    Loading,
    SectionEnd(SidebarSection),
}

impl PartialEq for SidebarRow {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            // Like a project header, a band header keeps its identity across a
            // collapse: only the chevron and the count change, not the row.
            (Self::Section { section: a, .. }, Self::Section { section: b, .. })
            | (Self::SectionEnd(a), Self::SectionEnd(b)) => a == b,
            (Self::ProjectHeader { group: a, .. }, Self::ProjectHeader { group: b, .. }) => {
                a.id == b.id
            }
            (
                Self::SessionGroupHeader { group: a, .. },
                Self::SessionGroupHeader { group: b, .. },
            ) => a.key == b.key,
            (
                Self::Session {
                    task: a,
                    origin: a_origin,
                    pinned: a_pinned,
                    nesting: a_nesting,
                    subline: a_subline,
                    ..
                },
                Self::Session {
                    task: b,
                    origin: b_origin,
                    pinned: b_pinned,
                    nesting: b_nesting,
                    subline: b_subline,
                    ..
                },
            ) => {
                a.id == b.id
                    && a_origin == b_origin
                    && a_pinned == b_pinned
                    && a_nesting.depth == b_nesting.depth
                    && a_subline == b_subline
            }
            (Self::Empty(a), Self::Empty(b)) => a == b,
            (
                Self::DirectoryMap {
                    project_id: a,
                    row: ar,
                },
                Self::DirectoryMap {
                    project_id: b,
                    row: br,
                },
            ) => a == b && ar == br,
            // The label flips between its folded and unfolded wording in place.
            (Self::SessionFold { key: a, .. }, Self::SessionFold { key: b, .. }) => a == b,
            (Self::Search, Self::Search) | (Self::Loading, Self::Loading) => true,
            _ => false,
        }
    }
}

impl Eq for SidebarRow {}

/// Return the minimal changed suffix used to update a `ListState`.
/// Content-only changes compare equal and keep the existing measurement.
pub(super) fn sidebar_changed_suffix<T: PartialEq>(
    previous: &Rc<Vec<T>>,
    next: &Rc<Vec<T>>,
) -> Option<(Range<usize>, usize)> {
    if Rc::ptr_eq(previous, next) || previous == next {
        return None;
    }
    let prefix = previous
        .iter()
        .zip(next.iter())
        .take_while(|(a, b)| a == b)
        .count();
    Some((prefix..previous.len(), next.len() - prefix))
}

fn sidebar_project_fingerprint(project: &backend_protocol::Project) -> u64 {
    let mut hasher = DefaultHasher::new();
    project.id.hash(&mut hasher);
    project.slug.hash(&mut hasher);
    project.name.hash(&mut hasher);
    project.git_repo_path.hash(&mut hasher);
    project.badge_color.hash(&mut hasher);
    project.is_general.hash(&mut hasher);
    hasher.finish()
}

fn hash_value<T: Hash>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Whether a session's references need asking for. They are kept per
/// session and change only when the session does, so passing the pointer
/// back over a row asks the server nothing.
fn relation_refs_due(
    requested: &mut HashMap<TaskId, chrono::DateTime<chrono::Utc>>,
    task: TaskId,
    updated_at: chrono::DateTime<chrono::Utc>,
) -> bool {
    requested.insert(task, updated_at) != Some(updated_at)
}

/// The delegation lines crossing the list item at `index`, in the item's own
/// coordinates: a session nested `depth` levels has its leading slot, `lead`
/// wide, at `lead_x(depth)` and its marker centered at `marker_y(height)`. It
/// fills its parent, so it must cover the item down to the next item's top
/// edge for the slices to meet. The slices are made when it is painted, for
/// an item in view and the nesting levels its width has room for.
pub(super) fn delegation_lines(
    tree: &Rc<DelegationTree>,
    index: usize,
    selected: Option<TaskId>,
    lead: f32,
    lead_x: impl Fn(usize) -> f32 + 'static,
    marker_y: impl Fn(f32) -> f32 + 'static,
) -> Option<gpui::Canvas<()>> {
    if !tree.spans(index) {
        return None;
    }
    let tree = tree.clone();
    Some(canvas(
        |_, _, _| (),
        move |bounds, (), window, _cx| {
            if !window.content_mask().bounds.intersects(&bounds) {
                return;
            }
            let height = f32::from(bounds.size.height);
            let width = f32::from(bounds.size.width);
            let rail_x = |depth| lead_x(depth) + lead / 2.0;
            let rails = (0..).take_while(|&depth| rail_x(depth) < width).count();
            let marker_y = marker_y(height);
            let at = |(x, y): (f32, f32)| bounds.origin + gpui::point(px(x), px(y));
            for slice in tree.slices(index, selected, rails) {
                let geometry = RailGeometry {
                    height,
                    marker_y,
                    start_y: marker_y + CONNECTOR_MARKER_HALF + CONNECTOR_MARKER_GAP,
                    rail_x: rail_x(slice.depth),
                    branch_x: lead_x(slice.depth + 1) - CONNECTOR_MARKER_GAP,
                    radius: CONNECTOR_BEND_RADIUS,
                };
                let mut line = gpui::PathBuilder::stroke(px(CONNECTOR_STROKE));
                for op in connector_path(slice.shape, geometry) {
                    match op {
                        ConnectorOp::Move(x, y) => line.move_to(at((x, y))),
                        ConnectorOp::Line(x, y) => line.line_to(at((x, y))),
                        ConnectorOp::Curve { control, to } => line.curve_to(at(to), at(control)),
                    }
                }
                if let Ok(path) = line.build() {
                    window.paint_path(
                        path,
                        if slice.emphasized {
                            p::delegation_line_selected()
                        } else {
                            p::delegation_line()
                        },
                    );
                }
            }
        },
    ))
}

/// Whether a session row may show a line under its title: always for the
/// session it continues or was delegated by away from its delegator, and
/// for everything else only with the summary line turned on.
fn row_has_subline(row: &SessionListRow, show_summary: bool) -> bool {
    show_summary
        || crate::session_rows::relation_subline(&row.task, row.nesting.depth > 0).is_some()
}

/// The mark at the left edge of a session the selected one continues, is
/// continued in, uses or is referenced by. It is as tall as its parent; a
/// delegation has none, since the tree's lines show it.
pub(super) fn relation_mark(relation: Option<ListRelation>) -> Option<gpui::Div> {
    let color = match relation? {
        ListRelation::Delegation => return None,
        ListRelation::Continuation => p::continuation(),
        ListRelation::Reference => p::quiet_text(),
    };
    Some(
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .w(px(RELATION_MARK_WIDTH))
            .flex()
            .items_center()
            .child(
                div()
                    .w_full()
                    .h(px(RELATION_MARK_HEIGHT))
                    .rounded_full()
                    .bg(color),
            ),
    )
}

/// What a band contributes below its heading: its children, or nothing at all
/// when the user has folded it away.
fn band_body<T>(children: Vec<T>, collapsed: bool) -> std::vec::IntoIter<T> {
    if collapsed { Vec::new() } else { children }.into_iter()
}

fn unordered_hash(values: impl IntoIterator<Item = u64>) -> u64 {
    values.into_iter().fold(0u64, |combined, value| {
        combined.wrapping_add(value.rotate_left((value & 31) as u32))
    })
}

/// Where a session row sits in the list and what it reports about the sessions
/// it delegated.
#[derive(Clone, Copy, Debug)]
pub(super) struct SidebarSessionRowPlacement {
    pub(super) pinned: bool,
    pub(super) nesting: SessionNesting,
    pub(super) running_delegations: usize,
}

/// See [`ChroShell::sidebar_relations`].
pub(super) struct SidebarRelations {
    /// The delegations between the panel's rows.
    tree: Rc<DelegationTree>,
    /// The session whose relations the panel shows.
    selected: Option<TaskId>,
    counterparts: HashMap<TaskId, ListRelation>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) enum SidebarGroupKey {
    Section(SidebarSection),
    Project(backend_protocol::ProjectId),
    SessionGroup(String),
}

#[derive(Clone)]
enum RowGroupBoundary {
    Section(SidebarSection),
    Group(SidebarGroupKey),
    Other,
}

fn row_group_ancestry(rows: impl Iterator<Item = RowGroupBoundary>) -> Vec<Vec<SidebarGroupKey>> {
    let mut ancestors = Vec::new();
    rows.map(|boundary| match boundary {
        RowGroupBoundary::Section(section) => {
            ancestors.clear();
            ancestors.push(SidebarGroupKey::Section(section));
            ancestors.clone()
        }
        RowGroupBoundary::Group(key) => {
            ancestors.truncate(1);
            let header = ancestors.clone();
            ancestors.push(key);
            header
        }
        RowGroupBoundary::Other => ancestors.clone(),
    })
    .collect()
}

pub(super) struct RevealGate<T> {
    target: Option<T>,
    revealed: bool,
}

impl<T> Default for RevealGate<T> {
    fn default() -> Self {
        Self {
            target: None,
            revealed: false,
        }
    }
}

impl<T: PartialEq> RevealGate<T> {
    fn request(&mut self, target: Option<T>, available: bool) -> bool {
        if self.target != target {
            self.target = target;
            self.revealed = false;
        }
        if self.target.is_some() && available && !self.revealed {
            self.revealed = true;
            true
        } else {
            false
        }
    }
}

/// The row that stands for `task` in the sidebar: its own row; else the row of
/// the nearest delegator whose collapsed subtree hides it; else the header of
/// the collapsed project or session group it belongs to.
pub(super) fn sidebar_reveal_row(
    rows: &[SidebarRow],
    tasks: &[backend_protocol::Task],
    task: TaskId,
) -> Option<usize> {
    let session_row = |id: TaskId| {
        rows.iter()
            .position(|row| matches!(row, SidebarRow::Session { task, .. } if task.id == id))
    };
    let delegator = |id: TaskId| {
        tasks
            .iter()
            .find(|candidate| candidate.id == id)
            .and_then(|candidate| candidate.delegated_from_id)
    };
    let mut seen = HashSet::new();
    let mut at = Some(task);
    while let Some(id) = at.filter(|id| seen.insert(*id)) {
        if let Some(index) = session_row(id) {
            return Some(index);
        }
        at = delegator(id);
    }
    rows.iter().position(|row| match row {
        SidebarRow::ProjectHeader { group, .. } => group.tasks.iter().any(|t| t.id == task),
        SidebarRow::SessionGroupHeader { group, .. } => group.tasks.iter().any(|t| t.id == task),
        _ => false,
    })
}

/// Whether row `ix` is laid out and lies wholly inside the viewport.
fn sidebar_row_fully_visible(state: &ListState, ix: usize) -> bool {
    let viewport = state.viewport_bounds();
    state
        .bounds_for_item(ix)
        .is_some_and(|row| row.top() >= viewport.top() && row.bottom() <= viewport.bottom())
}

/// Scroll the minimum distance that brings row `ix` fully into view.
///
/// A list only knows the heights of the rows it has laid out (the viewport and
/// its overdraw). Below that band the rows count as zero height, so a minimal
/// scroll computed through them falls short and leaves the row hidden; there
/// the row is placed at the top instead, which needs no heights at all.
fn reveal_sidebar_row(state: &ListState, ix: usize) {
    let viewport = state.viewport_bounds();
    let measured_path = ix <= state.logical_scroll_top().item_ix
        || state
            .bounds_for_item(ix)
            .is_some_and(|row| row.bottom() <= viewport.bottom() + px(SIDEBAR_LIST_OVERDRAW));
    if measured_path {
        state.scroll_to_reveal_item(ix);
    } else {
        state.scroll_to(ListOffset {
            item_ix: ix,
            offset_in_item: Pixels::ZERO,
        });
    }
}

/// Keeping the open session's row in view after the rows change under it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SidebarFollow {
    #[default]
    Idle,
    /// The row moved down past rows that are not laid out yet; check it once
    /// the next layout has measured them.
    AwaitLayout,
}

fn highlighted_label(text: &str, results: &SidebarMatches, context: bool) -> StyledText {
    let label = StyledText::new(text.to_owned());
    if context {
        return label;
    }
    let color = p::alpha(0xfacc15, if p::is_dark() { 0.28 } else { 0.38 });
    label.with_highlights(results.ranges(text).into_iter().map(|range| {
        (
            range,
            HighlightStyle {
                background_color: Some(color.into()),
                ..Default::default()
            },
        )
    }))
}

impl ChroShell {
    /// Allocation-light fingerprint of every input that can affect sidebar
    /// membership, ordering, grouping, or visible row content.
    pub(super) fn sidebar_rows_fingerprint(&self, cx: &App) -> u64 {
        let mut hasher = DefaultHasher::new();
        crate::session_grouping::read_group_mode(&self.draft_ui_state)
            .storage_value()
            .hash(&mut hasher);
        crate::session_preferences::read_sort_mode(&self.draft_ui_state)
            .storage_value()
            .hash(&mut hasher);
        for section in crate::session_preferences::collapsed_sections(&self.draft_ui_state) {
            section.hash(&mut hasher);
        }
        crate::session_preferences::nest_delegations(&self.draft_ui_state).hash(&mut hasher);
        crate::sidebar_view::read_chat_order(&self.draft_ui_state).hash(&mut hasher);
        crate::sidebar_view::read_show(&self.draft_ui_state)
            .summary
            .hash(&mut hasher);
        let filters = crate::sidebar_view::read_filters(&self.draft_ui_state);
        filters.hash(&mut hasher);
        // Membership follows read state and location only while a filter or
        // the grouping looks at them.
        if filters
            .status
            .contains(&crate::sidebar_view::StatusFilter::Unread)
        {
            for (task_id, at) in crate::session_read_state::read(&self.draft_ui_state) {
                task_id.hash(&mut hasher);
                at.hash(&mut hasher);
            }
        }
        if !filters.environment.is_empty()
            || crate::session_grouping::read_group_mode(&self.draft_ui_state)
                == crate::session_grouping::SessionGroupMode::Environment
        {
            let mut environments = self
                .session_environments(cx)
                .into_iter()
                .map(|(task, label)| {
                    (
                        task.to_string(),
                        crate::sidebar_view::environment_key(&label),
                    )
                })
                .collect::<Vec<_>>();
            environments.sort();
            environments.hash(&mut hasher);
        }
        for (task_id, pinned_at) in crate::session_preferences::read_pins(&self.draft_ui_state) {
            task_id.hash(&mut hasher);
            pinned_at.hash(&mut hasher);
        }
        self.local_now().date_naive().hash(&mut hasher);

        // The displayed list's generation stands for the feed and every
        // overlay on it, without hashing thousands of sessions per frame.
        self.sessions
            .read(cx)
            .display_tasks()
            .generation
            .hash(&mut hasher);
        // Status bands, filters, order and nesting counts read activities.
        self.sessions.read(cx).revision().hash(&mut hasher);

        for project in self.sessions.read(cx).backend_projects() {
            sidebar_project_fingerprint(project).hash(&mut hasher);
        }
        for project in &self.session_ui.open_project_tabs {
            project.id.hash(&mut hasher);
            project.slug.hash(&mut hasher);
            project.name.hash(&mut hasher);
            project.workspace_path.hash(&mut hasher);
        }
        self.workspace
            .layout
            .active_tab()
            .map(|tab| tab.id)
            .hash(&mut hasher);
        self.directories.snapshot.revision.hash(&mut hasher);
        unordered_hash(self.directories.projects.iter().map(|(id, state)| {
            hash_value(&(
                id,
                state.tree.shows_files,
                unordered_hash(state.tree.expanded.iter().map(hash_value)),
            ))
        }))
        .hash(&mut hasher);
        unordered_hash(self.collapsed_projects.iter().map(hash_value)).hash(&mut hasher);
        unordered_hash(self.unfolded_session_lists.iter().map(hash_value)).hash(&mut hasher);
        self.session_ui.active_task.hash(&mut hasher);
        unordered_hash(self.collapsed_session_groups.iter().map(hash_value)).hash(&mut hasher);
        unordered_hash(self.collapsed_delegations.iter().map(hash_value)).hash(&mut hasher);
        match &self.hydration {
            HydrationState::ShellOnly => 0u8.hash(&mut hasher),
            HydrationState::LoadingMetadata => 1u8.hash(&mut hasher),
            HydrationState::MetadataReady => 2u8.hash(&mut hasher),
            HydrationState::Ready => 3u8.hash(&mut hasher),
            HydrationState::Degraded(error) => {
                4u8.hash(&mut hasher);
                error.hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    pub(super) fn sidebar_rows_cached(&self, cx: &App) -> Rc<Vec<SidebarRow>> {
        // Directory subscriptions share the base fingerprint. Typing must
        // invalidate only the row projection, never those subscriptions.
        let base = self.sidebar_rows_fingerprint(cx);
        let fingerprint = if self.sidebar_search.open {
            hash_value(&(base, self.sidebar_search.input.read(cx).content()))
        } else {
            base
        };
        if self.sidebar_rows_fingerprint.get() != Some(fingerprint) {
            let rows = self.sidebar_rows(cx);
            *self.sidebar_row_ancestry.borrow_mut() =
                Rc::new(row_group_ancestry(rows.iter().map(|row| match row {
                    SidebarRow::Section { section, .. } => RowGroupBoundary::Section(*section),
                    SidebarRow::ProjectHeader { group, .. } => {
                        RowGroupBoundary::Group(SidebarGroupKey::Project(group.id))
                    }
                    SidebarRow::SessionGroupHeader { group, .. } => {
                        RowGroupBoundary::Group(SidebarGroupKey::SessionGroup(group.key.clone()))
                    }
                    _ => RowGroupBoundary::Other,
                })));
            // Opening a session makes the rows anew, for the fold keeps it in
            // view; the tree stays unless that changed which rows are listed.
            DelegationTree::sync(
                &mut self.sidebar_delegation_tree.borrow_mut(),
                rows.iter().map(|row| match row {
                    SidebarRow::Session { task, nesting, .. } => Some(TreeRow {
                        session: task.id,
                        delegator: task.delegated_from_id,
                        depth: nesting.depth,
                    }),
                    _ => None,
                }),
            );
            *self.sidebar_rows_snapshot.borrow_mut() = Rc::new(rows);
            self.sidebar_rows_fingerprint.set(Some(fingerprint));
        }
        self.sidebar_rows_snapshot.borrow().clone()
    }

    /// What the session list holds before it becomes rows: the sessions the
    /// customize menu's filters keep, pinned ones first, then the rest grouped
    /// as the menu says. The left panel and the edge list both read it.
    pub(super) fn session_list(&self, cx: &App) -> SessionList {
        self.session_list_for(&self.sidebar_listed_tasks(cx), cx)
    }

    fn session_list_for(&self, listed: &[backend_protocol::Task], cx: &App) -> SessionList {
        let pins = crate::session_preferences::read_pins(&self.draft_ui_state);
        let mut pinned_tasks = HashMap::new();
        let mut pinned_keys = listed
            .iter()
            .filter(|task| !pins.is_empty() && pins.contains_key(&task.id.to_string()))
            .map(|task| {
                pinned_tasks.insert(task.id.to_string(), task);
                let activity = self.session_activity(task, cx);
                crate::session_preferences::PinnedSessionKey {
                    id: task.id.to_string(),
                    needs_input: activity.needs_input(),
                    failed: activity == SessionActivity::Idle(SessionOutcome::Failed),
                }
            })
            .collect::<Vec<_>>();
        crate::session_preferences::sort_pinned(&mut pinned_keys, &pins);
        let pinned = pinned_keys
            .into_iter()
            .map(|key| pinned_tasks[&key.id].clone())
            .collect();
        let body = if crate::session_grouping::read_group_mode(&self.draft_ui_state)
            == crate::session_grouping::SessionGroupMode::Project
        {
            let scratch_ids = self
                .sessions
                .read(cx)
                .backend_projects()
                .iter()
                .filter(|project| project.is_general)
                .map(|project| project.id)
                .collect::<HashSet<_>>();
            SessionListBody::Projects {
                projects: self.sidebar_project_groups_for(listed, cx),
                chats: listed
                    .iter()
                    .filter(|task| {
                        scratch_ids.contains(&task.project_id)
                            && !pins.contains_key(&task.id.to_string())
                    })
                    .cloned()
                    .collect(),
            }
        } else {
            SessionListBody::Groups(self.sidebar_session_groups_for(listed, cx))
        };
        SessionList { pinned, body }
    }

    /// A group's sessions as rows: delegated sessions nested under their
    /// delegator when the menu says so. Pinned sessions keep their own order.
    pub(super) fn session_list_rows(
        &self,
        tasks: &[backend_protocol::Task],
        pinned: bool,
        cx: &App,
    ) -> Vec<SessionListRow> {
        self.session_rows_with_collapse(tasks, pinned, false, cx)
    }

    fn session_rows_with_collapse(
        &self,
        tasks: &[backend_protocol::Task],
        pinned: bool,
        searching: bool,
        cx: &App,
    ) -> Vec<SessionListRow> {
        // A tree sits with its newest member in a recency-sorted list, so one
        // whose delegated work is active does not sink. Name sorts, and the
        // urgency order of Pinned, keep the delegating session's own position.
        let rank = match crate::session_preferences::read_sort_mode(&self.draft_ui_state) {
            _ if pinned => SessionTreeRank::Root,
            ProjectSortMode::Recent => SessionTreeRank::Subtree,
            ProjectSortMode::NameAsc | ProjectSortMode::NameDesc => SessionTreeRank::Root,
        };
        let expanded = HashSet::new();
        build_session_rows(
            tasks,
            &SessionRowsOptions {
                nest: searching
                    || crate::session_preferences::nest_delegations(&self.draft_ui_state),
                collapsed: if searching {
                    &expanded
                } else {
                    &self.collapsed_delegations
                },
                rank,
                activity: &|task| self.session_activity(task, cx),
            },
        )
    }

    /// The short preview a long group folds to. The open session and the ones
    /// waiting on the user stay in it.
    pub(super) fn session_list_preview(
        &self,
        rows: &[SessionListRow],
        cx: &App,
    ) -> crate::session_rows::SessionRowsPreview {
        crate::session_rows::preview_session_rows(
            rows,
            |task| self.session_ui.active_task == Some(task.id),
            |task| self.session_activity(task, cx),
        )
    }

    fn sidebar_search_targets(&self) -> Vec<(usize, TaskId)> {
        let results = self.sidebar_search.results.borrow();
        self.sidebar_rows_snapshot
            .borrow()
            .iter()
            .enumerate()
            .filter_map(|(index, row)| {
                let SidebarRow::Session { task, .. } = row else {
                    return None;
                };
                results
                    .as_ref()
                    .is_none_or(|r| r.hits.contains(&task.id))
                    .then_some((index, task.id))
            })
            .collect()
    }

    fn set_sidebar_search(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let search = &mut self.sidebar_search;
        search.opened_at = (open && !search.open).then(|| ShellHost::now(cx));
        search.open = open;
        search.selected = None;
        search.reveal.set(open);
        search
            .input
            .update(cx, |input, cx| input.set_content("", cx));
        let focus = search.input.read(cx).focus_handle();
        if open {
            focus.focus(window, cx);
        } else if focus.is_focused(window) {
            self.restore_focus(window, cx);
        }
        self.notify_region(regions::Region::Sidebar, cx);
    }

    pub(super) fn handle_sidebar_search_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match key {
            "escape" => {
                let clear = !self.sidebar_search.input.read(cx).content().is_empty();
                self.set_sidebar_search(clear, window, cx);
            }
            "down" | "up" | "arrowdown" | "arrowup" => {
                let targets = self.sidebar_search_targets();
                let n = targets.len();
                if n != 0 {
                    let current = targets
                        .iter()
                        .position(|(_, id)| Some(*id) == self.sidebar_search.selected);
                    let next = if key.ends_with("down") {
                        current.map_or(0, |i| (i + 1) % n)
                    } else {
                        current.map_or(n - 1, |i| (i + n - 1) % n)
                    };
                    let (index, id) = targets[next];
                    self.sidebar_search.selected = Some(id);
                    reveal_sidebar_row(&self.sidebar_list_state, index);
                    self.notify_region(regions::Region::Sidebar, cx);
                }
            }
            _ => return false,
        }
        true
    }

    fn sidebar_search_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.sidebar_search.open;
        let label = self.text(T::SidebarSearch);
        self.accessible(
            "sidebar-search-toggle".to_owned(),
            super::accessibility::painted::PaintedNode::button(
                label.to_owned(),
                move |shell, window, cx| {
                    shell.set_sidebar_search(!open, window, cx);
                },
            ),
            div()
                .id("sidebar-search-toggle")
                .absolute()
                // The two existing 24px actions have a 4px gap and 2px inset.
                .right(px(58.0))
                .bottom(px(2.0))
                .size(px(24.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .when(open, |button| button.bg(p::primary_alpha(0.10)))
                .hover(|style| style.bg(p::row_action_hover()))
                .tooltip_text(cx, label, ui_core::MOTION.tooltip_delay)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |shell, _, window, cx| {
                        cx.stop_propagation();
                        shell.set_sidebar_search(!open, window, cx);
                    }),
                )
                .child(icon(
                    "search",
                    15.0,
                    if open { p::blue() } else { p::muted() },
                )),
        )
    }

    fn sidebar_search_field(&self, cx: &mut Context<Self>) -> AnyElement {
        use crate::motion::RevealExt as _;
        use crate::sidebar_view::StatusFilter;
        let filters = crate::sidebar_view::read_filters(&self.draft_ui_state);
        let input = &self.sidebar_search.input;
        let count = self
            .sidebar_search
            .results
            .borrow()
            .as_ref()
            .map(|r| r.hits.len());
        let dark = p::is_dark();
        let status = filters.status.first().copied();
        let field = search_header(input, cx)
            .flex()
            .items_center()
            .h(px(30.0))
            .gap(px(6.0))
            .pl(px(8.0))
            .pr(px(4.0))
            .rounded(px(7.0))
            .bg(if dark {
                p::alpha(0xffffff, 0.06)
            } else {
                p::alpha(0x141416, 0.05)
            })
            .border_1()
            .border_color(p::primary_alpha(0.0))
            .in_focus(|style| {
                style
                    .bg(p::hex(if dark { 0x202126 } else { 0xffffff }))
                    .border_color(p::primary_alpha(0.55))
                    .shadow(vec![gpui::BoxShadow {
                        color: p::primary_alpha(0.12).into(),
                        offset: Point::default(),
                        blur_radius: px(0.0),
                        spread_radius: px(3.0),
                        inset: false,
                    }])
            })
            .on_mouse_down_out(cx.listener(|shell, _, window, cx| {
                if shell.sidebar_search.input.read(cx).content().is_empty() {
                    shell.set_sidebar_search(false, window, cx);
                }
            }))
            .child(icon("search", 15.0, p::muted()))
            .when_some(status, |field, status| {
                let name = self.text(match status {
                    StatusFilter::NeedsInput => T::StateNeedsInput,
                    StatusFilter::Running => T::StateRunning,
                    StatusFilter::Unread => T::SidebarFilterUnread,
                    StatusFilter::Failed => T::StateFailed,
                    StatusFilter::Pending => T::StatePending,
                    StatusFilter::Completed => T::StateCompleted,
                });
                let extra = filters.status.len() - 1;
                let label = if extra == 0 {
                    name.to_owned()
                } else {
                    format!("{name} +{extra}")
                };
                field.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(3.0))
                        .h(px(20.0))
                        .pl(px(7.0))
                        .pr(px(3.0))
                        .rounded(px(5.0))
                        .bg(p::primary_alpha(0.12))
                        .text_color(p::blue())
                        .text_size(px(11.5))
                        .child(label)
                        .child(
                            div()
                                .id("sidebar-search-remove-status")
                                .size(px(14.0))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(3.0))
                                .hover(|style| style.bg(p::primary_alpha(0.18)))
                                .on_click(cx.listener(move |shell, _, window, cx| {
                                    shell.apply_customize_action(
                                        sidebar_customize::CustomizeAction::Status(status),
                                        cx,
                                    );
                                    shell
                                        .sidebar_search
                                        .input
                                        .read(cx)
                                        .focus_handle()
                                        .focus(window, cx);
                                }))
                                .child(icon("x", 10.0, p::blue())),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(input.clone()),
            )
            .when_some(count, |field, n| {
                field.child(
                    div()
                        .flex_none()
                        .whitespace_nowrap()
                        .text_color(p::quiet_text())
                        .text_size(px(11.5))
                        .child(
                            self.text_with(T::SidebarMatchCount, &[("matches", &n.to_string())]),
                        ),
                )
            })
            .child(
                div()
                    .id("sidebar-search-clear")
                    .size(px(20.0))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .rounded(px(5.0))
                    .hover(|style| style.bg(p::row_action_hover()))
                    .on_click(cx.listener(|shell, _, window, cx| {
                        shell.handle_sidebar_search_key("escape", window, cx);
                    }))
                    .child(icon("x", 12.0, p::quiet_text())),
            );
        div()
            .px(px(1.0))
            .pt(px(2.0))
            .pb(px(4.0))
            .child(field)
            .reveal_at(
                self.sidebar_search.opened_at,
                4.0,
                Duration::from_millis(160),
            )
            .into_any_element()
    }

    fn sidebar_search_result(
        &self,
        task: &backend_protocol::Task,
        placement: SidebarSessionRowPlacement,
        index: usize,
        results: &SidebarMatches,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = task.id;
        let context = !results.hits.contains(&id);
        let nesting = placement.nesting;
        let active = self.session_ui.active_task == Some(id);
        let focus = self
            .conversation_views
            .sidebar_session_focus_handles
            .borrow_mut()
            .entry(id)
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
        let activity = self.session_activity(task, cx);
        let trailing = if activity.is_busy() {
            self.session_activity_indicator(activity.needs_input())
        } else {
            self.session_row_detail(task, index, cx)
        };
        let mut labels = div().flex_1().min_w_0().flex().flex_col().child(
            div()
                .ellipsize()
                .text_size(px(13.5))
                .line_height(px(20.0))
                .text_color(if context { p::quiet_text() } else { p::text() })
                .when(!context && self.sidebar_task_unread(task, cx), |d| {
                    d.font_weight(gpui::FontWeight::SEMIBOLD)
                })
                .child(highlighted_label(
                    if task.title.is_empty() {
                        self.text(T::SessionUnresolved)
                    } else {
                        &task.title
                    },
                    results,
                    context,
                )),
        );
        if let Some(title) = &task.forked_from_title {
            let label = self.text_with(T::ForkedFrom, &[("title", title)]);
            labels = labels.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .min_w_0()
                    .child(icon("git-branch", 12.0, p::continuation()))
                    .child(
                        div()
                            .min_w_0()
                            .ellipsize()
                            .text_size(px(12.5))
                            .line_height(px(18.0))
                            .text_color(p::continuation())
                            .child(highlighted_label(&label, results, context)),
                    ),
            );
        }
        let title = task.title.clone();
        let keyboard_title = title.clone();
        let shown = nesting.direct_child_count;
        let total = results.children.get(&id).copied().unwrap_or(0);
        let mut other = nesting;
        other.direct_child_count = 0;
        let marker = self.session_leading_marker(task, cx);
        let row = render::sidebar_row(nesting.depth, marker)
            .py(px(6.0))
            .track_focus(&focus)
            .focus_visible(p::focus_ring_style)
            .when(active, |row| row.bg(p::pressed()))
            .when(self.sidebar_search.selected == Some(id), |row| {
                row.shadow(vec![gpui::BoxShadow {
                    color: p::primary_alpha(0.55).into(),
                    offset: Point::default(),
                    blur_radius: px(0.0),
                    spread_radius: px(1.0),
                    inset: true,
                }])
            })
            .hover(|style| style.bg(p::hover()))
            .on_key_down(cx.listener(move |shell, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                    cx.stop_propagation();
                    window.prevent_default();
                    shell.open_session(id, keyboard_title.clone(), cx);
                }
            }))
            .child(labels)
            .children(self.session_delegation_controls(
                id,
                other,
                placement.running_delegations,
                index,
                cx,
            ))
            .when(total > 0, |row| {
                row.child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(2.0))
                        .h(px(20.0))
                        .px(px(5.0))
                        .rounded_full()
                        .bg(p::primary_alpha(0.12))
                        .text_color(p::unread_marker())
                        .text_size(px(12.5))
                        .child(icon("send", 13.0, p::unread_marker()))
                        .child(format!("{shown}/{total}")),
                )
            })
            .child(render::session_row_trailing_slot(trailing));
        render::session_row_target(
            div()
                .id(SharedString::from(format!("sidebar-session-{id}")))
                .cursor_pointer()
                .on_click(cx.listener(move |shell, event: &ClickEvent, _, cx| {
                    if event.standard_click() {
                        shell.open_session(id, title.clone(), cx);
                    }
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |shell, event: &MouseDownEvent, window, cx| {
                        shell.open_session_menu(
                            id,
                            SessionMenuAnchor::Pointer(event.position),
                            window,
                            cx,
                        );
                    }),
                ),
            row,
        )
    }

    fn narrow_sidebar_list(&self, list: &mut SessionList, cx: &App) -> SidebarMatches {
        let mut results = SidebarMatches::new(self.sidebar_search.input.read(cx).content());
        let filters = crate::sidebar_view::read_filters(&self.draft_ui_state);
        let projects = self
            .sessions
            .read(cx)
            .backend_projects()
            .iter()
            .filter(|p| results.contains(&p.name))
            .map(|p| p.id)
            .chain(
                self.session_ui
                    .open_project_tabs
                    .iter()
                    .filter(|tab| results.contains(&tab.name))
                    .filter_map(|tab| tab.id.parse().ok()),
            )
            .collect();
        let accepts = |task: &backend_protocol::Task| {
            !filters.is_active() || filters.matches(&self.sidebar_filter_facts(task, cx))
        };
        results.narrow(&mut list.pinned, &projects, accepts);
        match &mut list.body {
            SessionListBody::Projects {
                projects: groups,
                chats,
            } => {
                for group in groups {
                    let total = group.tasks.len();
                    let before = results.hits.len();
                    results.narrow(&mut group.tasks, &projects, accepts);
                    results
                        .projects
                        .insert(group.id, (results.hits.len() - before, total));
                }
                results.narrow(chats, &projects, accepts);
            }
            SessionListBody::Groups(groups) => {
                for group in groups.iter_mut() {
                    results.narrow(&mut group.tasks, &projects, accepts);
                }
                groups.retain(|group| !group.tasks.is_empty());
            }
        }
        results
    }

    fn sidebar_rows(&self, cx: &App) -> Vec<SidebarRow> {
        let filters = crate::sidebar_view::read_filters(&self.draft_ui_state);
        let searching = self.sidebar_search.open
            && (!self
                .sidebar_search
                .input
                .read(cx)
                .content()
                .trim()
                .is_empty()
                || filters.is_active());
        // Apply menu filters together with text, after grouping, so a parent
        // that fails a status filter can still explain a matching child.
        let visible_tasks = if searching {
            self.sidebar_ordered_tasks(&Default::default(), cx)
        } else {
            self.sidebar_ordered_tasks(&filters, cx)
        };
        if visible_tasks.is_empty() && !self.hydration.is_ready() && !self.sidebar_search.open {
            self.sidebar_search.results.replace(None);
            return vec![match self.hydration {
                HydrationState::Degraded(_) => {
                    SidebarRow::Empty(SidebarEmptyKey::SessionsUnavailable)
                }
                _ => SidebarRow::Loading,
            }];
        }
        let mut list = self.session_list_for(&visible_tasks, cx);
        let results = searching.then(|| self.narrow_sidebar_list(&mut list, cx));
        let any_hits = results
            .as_ref()
            .is_some_and(|results| !results.hits.is_empty());
        self.sidebar_search.results.replace(results);
        let SessionList { pinned, body } = list;
        let session_rows = |tasks: &[backend_protocol::Task], pinned| {
            self.session_rows_with_collapse(tasks, pinned, searching, cx)
        };

        let collapsed_sections =
            crate::session_preferences::collapsed_sections(&self.draft_ui_state);
        let is_collapsed =
            |section: SidebarSection| !searching && collapsed_sections.contains(&section);

        // Counted over every session, archived and hidden ones included: a row
        // still waits on a delegated session the list does not show.
        let running_delegations = crate::session_relations::running_delegation_counts(
            self.sessions.read(cx).backend_tasks(),
            |task| self.session_activity(task, cx),
        );
        let show_summary = crate::sidebar_view::read_show(&self.draft_ui_state).summary;
        let session_row = |row: SessionListRow, origin, pinned| SidebarRow::Session {
            running_delegations: running_delegations.get(&row.task.id).copied().unwrap_or(0),
            subline: row_has_subline(&row, show_summary),
            nesting: row.nesting,
            task: Box::new(row.task),
            origin,
            pinned,
        };

        let section_rows = |tasks: &[backend_protocol::Task], key| {
            let items = session_rows(tasks, false);
            if searching {
                items
                    .into_iter()
                    .map(|row| session_row(row, None, false))
                    .collect()
            } else {
                self.foldable_session_rows(items, key, |row| session_row(row, None, false), cx)
            }
        };

        let mut rows = Vec::new();
        if !pinned.is_empty() {
            let collapsed = is_collapsed(SidebarSection::Pinned);
            rows.push(SidebarRow::Section {
                section: SidebarSection::Pinned,
                collapsed,
                count: pinned.len(),
            });
            let pinned_rows = session_rows(&pinned, true);
            for row in band_body(pinned_rows, collapsed) {
                let origin = self
                    .sessions
                    .read(cx)
                    .backend_projects()
                    .iter()
                    .find(|project| project.id == row.task.project_id)
                    .map(|project| {
                        if project.is_general {
                            SidebarTaskOrigin::Chats
                        } else {
                            SidebarTaskOrigin::Project(project.id)
                        }
                    });
                rows.push(session_row(row, origin, true));
            }
            rows.push(SidebarRow::SectionEnd(SidebarSection::Pinned));
        }

        // While filters narrow the list, a project or band they leave empty is
        // left out rather than shown as "No chats".
        let filtering = searching || filters.is_active();
        match body {
            SessionListBody::Projects {
                projects: mut project_groups,
                chats: chat_tasks,
            } => {
                let projects_collapsed = is_collapsed(SidebarSection::Projects);
                if filtering {
                    project_groups.retain(|group| !group.tasks.is_empty());
                }
                rows.push(SidebarRow::Section {
                    section: SidebarSection::Projects,
                    collapsed: projects_collapsed,
                    count: project_groups.len(),
                });
                if self.sidebar_search.open {
                    rows.push(SidebarRow::Search);
                }
                if projects_collapsed || (project_groups.is_empty() && any_hits) {
                    // A collapsed band hides its emptiness too.
                } else if project_groups.is_empty() {
                    rows.push(SidebarRow::Empty(if filtering {
                        SidebarEmptyKey::NoMatches
                    } else {
                        SidebarEmptyKey::Section(SidebarSection::Projects)
                    }));
                } else {
                    for group in project_groups {
                        let collapsed = !searching && self.collapsed_projects.contains(&group.id);
                        rows.push(SidebarRow::ProjectHeader {
                            group: group.clone(),
                            collapsed,
                        });
                        if !collapsed {
                            if !searching
                                && self
                                    .directories
                                    .projects
                                    .get(&group.id)
                                    .is_some_and(|state| state.tree.shows_files)
                            {
                                rows.extend(self.project_map_rows(group.id, cx).into_iter().map(
                                    |row| SidebarRow::DirectoryMap {
                                        project_id: group.id,
                                        row,
                                    },
                                ));
                            } else if group.tasks.is_empty() {
                                rows.push(SidebarRow::Empty(SidebarEmptyKey::Project(group.id)));
                            } else {
                                rows.extend(section_rows(
                                    &group.tasks,
                                    SidebarFoldKey::Project(group.id),
                                ));
                            }
                        }
                    }
                }
                rows.push(SidebarRow::SectionEnd(SidebarSection::Projects));

                if filtering && chat_tasks.is_empty() {
                    return rows;
                }
                let chats_collapsed = is_collapsed(SidebarSection::Chats);
                rows.push(SidebarRow::Section {
                    section: SidebarSection::Chats,
                    collapsed: chats_collapsed,
                    count: chat_tasks.len(),
                });
                if chats_collapsed {
                    // A collapsed band hides its emptiness too.
                } else if chat_tasks.is_empty() {
                    rows.push(SidebarRow::Empty(SidebarEmptyKey::Section(
                        SidebarSection::Chats,
                    )));
                } else {
                    rows.extend(section_rows(&chat_tasks, SidebarFoldKey::Chats));
                }
                rows.push(SidebarRow::SectionEnd(SidebarSection::Chats));
            }
            SessionListBody::Groups(session_groups) => {
                let sessions_collapsed = is_collapsed(SidebarSection::Sessions);
                rows.push(SidebarRow::Section {
                    section: SidebarSection::Sessions,
                    collapsed: sessions_collapsed,
                    // Named groups are the band's direct children; an unnamed one
                    // holds the flat session list, which is.
                    count: session_groups
                        .iter()
                        .map(|group| {
                            if group.name.is_empty() {
                                group.tasks.len()
                            } else {
                                1
                            }
                        })
                        .sum(),
                });
                if self.sidebar_search.open {
                    rows.push(SidebarRow::Search);
                }
                if !sessions_collapsed && session_groups.is_empty() && !any_hits {
                    rows.push(SidebarRow::Empty(if filtering {
                        SidebarEmptyKey::NoMatches
                    } else {
                        SidebarEmptyKey::Section(SidebarSection::Sessions)
                    }));
                }
                for group in band_body(session_groups, sessions_collapsed) {
                    let has_header = !group.name.is_empty();
                    let collapsed = !searching
                        && has_header
                        && self.collapsed_session_groups.contains(&group.key);
                    if has_header {
                        rows.push(SidebarRow::SessionGroupHeader {
                            group: group.clone(),
                            collapsed,
                        });
                    }
                    if !collapsed {
                        rows.extend(session_rows(&group.tasks, false).into_iter().map(|row| {
                            let origin = Some(SidebarTaskOrigin::Project(row.task.project_id));
                            session_row(row, origin, false)
                        }));
                    }
                }
                rows.push(SidebarRow::SectionEnd(SidebarSection::Sessions));
            }
        }
        rows
    }

    /// A section's session rows, folded to a short preview when the list is
    /// long. The last previewed row fades to show the list continues, and a
    /// trailing control unfolds the rest (and folds it back).
    fn foldable_session_rows(
        &self,
        session_rows: Vec<SessionListRow>,
        key: SidebarFoldKey,
        session_row: impl Fn(SessionListRow) -> SidebarRow,
        cx: &App,
    ) -> Vec<SidebarRow> {
        let preview = self.session_list_preview(&session_rows, cx);
        let unfolded = self.unfolded_session_lists.contains(&key);
        let folded = preview.hidden_count > 0 && !unfolded;
        let shown = if folded {
            preview.visible
        } else {
            session_rows
        };
        let mut rows = shown.into_iter().map(session_row).collect::<Vec<_>>();
        if preview.hidden_count > 0 {
            rows.push(SidebarRow::SessionFold {
                key,
                hidden_count: preview.hidden_count,
                unfolded: !folded,
            });
        }
        rows
    }

    pub(super) fn toggle_session_list_fold(&mut self, key: SidebarFoldKey, cx: &mut Context<Self>) {
        if !self.unfolded_session_lists.remove(&key) {
            self.unfolded_session_lists.insert(key);
        }
        cx.notify();
    }

    fn sidebar_row_focus_handle(
        &self,
        row: &SidebarRow,
        cx: &mut Context<Self>,
    ) -> Option<FocusHandle> {
        match row {
            SidebarRow::Search => return Some(self.sidebar_search.input.read(cx).focus_handle()),
            SidebarRow::Section { section, .. } => {
                return Some(self.header_focus_handle(
                    format!("sidebar-section-{}", section.storage_value()),
                    cx,
                ));
            }
            SidebarRow::ProjectHeader { group, .. } => {
                return Some(self.header_focus_handle(format!("sidebar-project-{}", group.id), cx));
            }
            _ => {}
        }
        if let SidebarRow::DirectoryMap {
            project_id,
            row: directory_map::MapRow::Entry { path, .. },
        } = row
        {
            return Some(
                self.directories
                    .row_focus
                    .borrow_mut()
                    .entry((*project_id, path.clone()))
                    .or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone(),
            );
        }
        if let SidebarRow::SessionFold { key, .. } = row {
            return Some(
                self.conversation_views
                    .sidebar_fold_focus_handles
                    .borrow_mut()
                    .entry(*key)
                    .or_insert_with(|| cx.focus_handle().tab_stop(true))
                    .clone(),
            );
        }
        let SidebarRow::Session { task, .. } = row else {
            return None;
        };
        Some(
            self.conversation_views
                .sidebar_session_focus_handles
                .borrow_mut()
                .entry(task.id)
                .or_insert_with(|| cx.focus_handle().tab_stop(true))
                .clone(),
        )
    }

    /// Keeps focused and hovered references fresh as stream updates add
    /// delegations or references.
    pub(super) fn sync_relation_refs(&self, cx: &App) {
        let mut requested = self.relation_refs_requested.borrow_mut();
        for task_id in [
            self.session_ui.active_task,
            self.sidebar_relation_hovered_session,
            self.edge_hovered_task(),
        ]
        .into_iter()
        .flatten()
        {
            let Some(task) = self.sessions.read(cx).backend_task(task_id) else {
                continue;
            };
            if relation_refs_due(&mut requested, task.id, task.updated_at) {
                self.api.request_task_references(task.id);
            }
        }
    }

    pub(super) fn sidebar_relation_list_hover(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if !hovered && self.sidebar_relation_hovered_session.take().is_some() {
            self.notify_region(regions::Region::Sidebar, cx);
        }
    }

    /// The relations a session list shows: the hovered session's, or the
    /// focused session's while no hovered session has any.
    pub(super) fn shown_relations(
        &self,
        hovered: Option<TaskId>,
        cx: &App,
    ) -> Option<ListRelations> {
        let sessions = self.sessions.read(cx);
        [hovered, self.session_ui.active_task]
            .into_iter()
            .flatten()
            .find_map(|task_id| {
                let refs = sessions
                    .task_references()
                    .get(&task_id)
                    .and_then(|r| r.current());
                list_relations(
                    task_id,
                    refs.map_or(&[], |r| r.outgoing.as_slice()),
                    refs.map_or(&[], |r| r.incoming.as_slice()),
                    sessions.backend_tasks(),
                )
            })
    }

    /// How the panel's rows show delegations and the selected session's
    /// other relations.
    pub(super) fn sidebar_relations(&self, cx: &App) -> SidebarRelations {
        let shown = self.shown_relations(self.sidebar_relation_hovered_session, cx);
        SidebarRelations {
            tree: self.sidebar_delegation_tree.borrow().clone(),
            selected: shown.as_ref().map(|shown| shown.session),
            counterparts: shown.map(|shown| shown.counterparts).unwrap_or_default(),
        }
    }

    /// The session shown in the active tab, which the sidebar follows.
    fn sidebar_followed_task(&self) -> Option<TaskId> {
        self.workspace
            .layout
            .active_tab()
            .and_then(|tab| self.task_id_for_tab(tab.id))
    }

    pub(super) fn sync_sidebar_reveals(&self, rows: &[SidebarRow], cx: &mut Context<Self>) {
        if self.sidebar_search.open {
            if self.sidebar_search.reveal.replace(false) {
                if let Some(index) = rows
                    .iter()
                    .position(|row| matches!(row, SidebarRow::Search))
                {
                    reveal_sidebar_row(&self.sidebar_list_state, index);
                }
            }
            return;
        }
        let task = self.sidebar_followed_task();
        let project = crate::workspace_shell::sidebar_project_to_reveal(
            task,
            self.workspace
                .active_project()
                .and_then(|project| project.server_project_id),
        );
        let session_index = task.and_then(|task| {
            sidebar_reveal_row(rows, self.sessions.read(cx).backend_tasks(), task)
        });
        let project_index = rows.iter().position(|row| matches!(row, SidebarRow::ProjectHeader { group, .. } if Some(group.id) == project));
        let laid_out = self.sidebar_list_state.viewport_bounds().size.height > Pixels::ZERO;
        if laid_out {
            if let Some(task_id) = task {
                if let Some((index, project)) =
                    rows.iter().enumerate().find_map(|(index, row)| match row {
                        SidebarRow::DirectoryMap {
                            project_id,
                            row: directory_map::MapRow::Entry { focused: true, .. },
                        } => Some((index, *project_id)),
                        _ => None,
                    })
                {
                    if self.directories.scrolled.borrow().get(&project) != Some(&task_id) {
                        reveal_sidebar_row(&self.sidebar_list_state, index);
                        self.directories
                            .scrolled
                            .borrow_mut()
                            .insert(project, task_id);
                    }
                }
            }
        }
        if self
            .sidebar_session_reveal
            .borrow_mut()
            .request(task, laid_out && session_index.is_some())
        {
            reveal_sidebar_row(&self.sidebar_list_state, session_index.unwrap());
            self.sidebar_follow.set(SidebarFollow::Idle);
        }
        if self
            .sidebar_project_reveal
            .borrow_mut()
            .request(project, laid_out && project_index.is_some())
        {
            // Explicit navigation must replace any in-flight wheel gesture,
            // including its visual overscroll. A plain offset change leaves
            // that gesture attached to the list.
            self.sidebar_list_state.reset(0);
            self.sidebar_list_state.splice_focusable(
                0..0,
                rows.iter()
                    .map(|row| self.sidebar_row_focus_handle(row, cx)),
            );
            self.sidebar_list_state.scroll_to(ListOffset {
                item_ix: project_index.unwrap(),
                offset_in_item: Pixels::ZERO,
            });
        }
        if !laid_out {
            cx.notify();
        }
        self.sidebar_group_reveals.borrow_mut().sync(
            rows.iter().filter_map(|row| match row {
                SidebarRow::Section {
                    section,
                    collapsed: false,
                    ..
                } => Some(SidebarGroupKey::Section(*section)),
                SidebarRow::ProjectHeader {
                    group,
                    collapsed: false,
                } => Some(SidebarGroupKey::Project(group.id)),
                SidebarRow::SessionGroupHeader {
                    group,
                    collapsed: false,
                } => Some(SidebarGroupKey::SessionGroup(group.key.clone())),
                _ => None,
            }),
            ShellHost::now(cx),
            true,
        );
    }

    pub(super) fn sync_sidebar_rows(&self, rows: &Rc<Vec<SidebarRow>>, cx: &mut Context<Self>) {
        self.settle_sidebar_follow(cx);
        let scroll_top = self.sidebar_list_state.logical_scroll_top();
        let change = sidebar_changed_suffix(&self.sidebar_row_cache.borrow(), rows);
        let Some((old_range, inserted_count)) = change else {
            *self.sidebar_row_cache.borrow_mut() = rows.clone();
            return;
        };
        let anchor = self
            .sidebar_row_cache
            .borrow()
            .get(scroll_top.item_ix)
            .cloned();
        // The open session's row is followed while the reader can see it: a
        // reorder that carries it elsewhere scrolls along with it. A row the
        // reader has scrolled away from stays where it is.
        let followed = self.sidebar_followed_task().filter(|&task| {
            if self.sidebar_search.open {
                return false;
            }
            sidebar_reveal_row(
                &self.sidebar_row_cache.borrow(),
                self.sessions.read(cx).backend_tasks(),
                task,
            )
            .is_some_and(|ix| sidebar_row_fully_visible(&self.sidebar_list_state, ix))
        });
        let inserted_start = old_range.start;
        let focus_handles = rows[inserted_start..inserted_start + inserted_count]
            .iter()
            .map(|row| self.sidebar_row_focus_handle(row, cx))
            .collect::<Vec<_>>();
        self.sidebar_list_state
            .splice_focusable(old_range, focus_handles);
        if let Some(anchor) = anchor {
            if let Some(item_ix) = rows.iter().position(|row| row == &anchor) {
                self.sidebar_list_state.scroll_to(ListOffset {
                    item_ix,
                    offset_in_item: scroll_top.offset_in_item,
                });
            }
        }
        if let Some(task) = followed {
            match sidebar_reveal_row(rows, self.sessions.read(cx).backend_tasks(), task) {
                Some(ix) if ix <= self.sidebar_list_state.logical_scroll_top().item_ix => {
                    self.sidebar_list_state.scroll_to_reveal_item(ix);
                }
                // Rows from the first change on are measured again by the next
                // layout; until then a row among them cannot be placed exactly.
                Some(ix) if ix >= inserted_start => {
                    self.sidebar_follow.set(SidebarFollow::AwaitLayout);
                    cx.notify();
                }
                _ => {}
            }
        }
        *self.sidebar_row_cache.borrow_mut() = rows.clone();
    }

    /// Finish a follow left waiting for layout: the rows laid out since then
    /// are the cached ones, now measured.
    fn settle_sidebar_follow(&self, cx: &App) {
        if self.sidebar_follow.replace(SidebarFollow::Idle) != SidebarFollow::AwaitLayout
            || self.sidebar_list_state.viewport_bounds().size.height <= Pixels::ZERO
        {
            return;
        }
        let Some(task) = self.sidebar_followed_task() else {
            return;
        };
        let ix = sidebar_reveal_row(
            &self.sidebar_row_cache.borrow(),
            self.sessions.read(cx).backend_tasks(),
            task,
        );
        if let Some(ix) = ix.filter(|&ix| !sidebar_row_fully_visible(&self.sidebar_list_state, ix))
        {
            reveal_sidebar_row(&self.sidebar_list_state, ix);
        }
    }

    pub(super) fn sidebar_section_label_text(&self, section: SidebarSection) -> &'static str {
        match section {
            SidebarSection::Pinned => self.text(T::PinnedSection),
            SidebarSection::Projects => self.text(T::Projects),
            SidebarSection::Chats => self.text(T::ChatsSection),
            SidebarSection::Sessions => self.text(T::CommandPaletteSessions),
        }
    }

    fn sidebar_origin_label(&self, origin: &SidebarTaskOrigin, cx: &App) -> Option<String> {
        match origin {
            SidebarTaskOrigin::Chats => Some(self.text(T::ChatsSection).to_string()),
            SidebarTaskOrigin::Project(project_id) => self
                .sessions
                .read(cx)
                .backend_projects()
                .iter()
                .find(|project| project.id == *project_id)
                .map(|project| project.name.clone()),
        }
    }

    /// What a sidebar row is to assistive technology, under the key it is
    /// published by: the rows a screen reader can open (projects, sessions,
    /// files of a project) and the labels that stand in for empty lists.
    fn sidebar_row_node(
        &self,
        row: &SidebarRow,
        cx: &App,
    ) -> Option<(String, super::accessibility::painted::PaintedNode)> {
        use super::accessibility::painted::PaintedNode;
        use crate::accessibility::NodeState;
        Some(match row {
            SidebarRow::Section {
                section,
                collapsed,
                count,
            } => {
                let section = *section;
                (
                    format!("sidebar-section-{section:?}"),
                    PaintedNode::button(
                        format!("{} ({count})", self.sidebar_section_label_text(section)),
                        move |shell, _window, cx| {
                            shell.toggle_sidebar_section_collapsed(section, cx)
                        },
                    )
                    .state(NodeState {
                        expanded: Some(!collapsed),
                        ..NodeState::default()
                    }),
                )
            }
            SidebarRow::ProjectHeader { group, collapsed } => (
                format!("sidebar-project-{}", group.id),
                routed_node(
                    accesskit::Role::Button,
                    group.name.clone(),
                    format!("project.open:{}", group.id),
                )
                .state(NodeState {
                    selected: self
                        .workspace
                        .active_project()
                        .is_some_and(|active| active.server_project_id == Some(group.id)),
                    expanded: Some(!collapsed),
                    ..NodeState::default()
                }),
            ),
            SidebarRow::Session { task, .. } => (
                format!("sidebar-session-{}", task.id),
                routed_node(
                    accesskit::Role::Button,
                    task.title.clone(),
                    format!("session.open:{}", task.id),
                )
                .state(NodeState {
                    selected: self.session_ui.active_task == Some(task.id),
                    ..NodeState::default()
                }),
            ),
            SidebarRow::DirectoryMap {
                project_id,
                row:
                    directory_map::MapRow::Entry {
                        path,
                        label,
                        directory,
                        expanded,
                        selected,
                        focused,
                        activity,
                        ..
                    },
            } => {
                let mut label = label.clone();
                if *focused {
                    if let Some(project) = self
                        .sessions
                        .read(cx)
                        .backend_projects()
                        .iter()
                        .find(|project| project.id == *project_id)
                    {
                        label.push_str(" · ");
                        label.push_str(&project.name);
                    }
                }
                if let Some(awaiting) = activity {
                    label.push_str(" · ");
                    label.push_str(self.text(if *awaiting {
                        T::SessionAwaitingInput
                    } else {
                        T::WaitingMessage
                    }));
                }
                (
                    format!("sidebar-map-{project_id}-{path}"),
                    routed_node(
                        accesskit::Role::TreeItem,
                        label,
                        format!(
                            "directory.map:{project_id}:{}:{path}",
                            if *directory { "d" } else { "f" }
                        ),
                    )
                    .state(NodeState {
                        selected: *selected,
                        expanded: directory.then_some(*expanded),
                        ..NodeState::default()
                    }),
                )
            }
            SidebarRow::DirectoryMap { project_id, row } => (
                format!("sidebar-map-message-{project_id}"),
                PaintedNode::text(self.text(if matches!(row, directory_map::MapRow::Loading) {
                    T::LoadingMessage
                } else {
                    T::MapTooManyFiles
                })),
            ),
            SidebarRow::Empty(key) => (
                format!("sidebar-empty-{key:?}"),
                PaintedNode::text(match key {
                    SidebarEmptyKey::Section(SidebarSection::Projects) => {
                        self.text(T::NoProjectsYet)
                    }
                    SidebarEmptyKey::SessionsUnavailable => "Sessions unavailable",
                    SidebarEmptyKey::NoMatches => self.text(T::SidebarNoMatches),
                    _ => self.text(T::NoChats),
                }),
            ),
            SidebarRow::Loading => (
                "sidebar-loading".to_owned(),
                PaintedNode::text(self.text(T::LoadingMessage)),
            ),
            _ => return None,
        })
    }

    pub(super) fn render_sidebar_virtual_row(
        &self,
        index: usize,
        rows: &[SidebarRow],
        relations: &SidebarRelations,
        ancestry: &[Vec<SidebarGroupKey>],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row) = rows.get(index) else {
            return div().into_any_element();
        };
        let results = self.sidebar_search.results.borrow();
        let element = match row {
            SidebarRow::Search => self.sidebar_search_field(cx),
            SidebarRow::Section {
                section,
                collapsed,
                count,
            } => {
                let header = self.sidebar_section_header(*section, *collapsed, *count, cx);
                if matches!(section, SidebarSection::Projects | SidebarSection::Sessions) {
                    div()
                        .relative()
                        .child(header)
                        .child(self.sidebar_search_button(cx))
                        .into_any_element()
                } else {
                    header
                }
            }
            SidebarRow::ProjectHeader { group, collapsed } => {
                let header = self.sidebar_project_header(group, *collapsed, index, cx);
                let count = results.as_ref().and_then(|r| r.projects.get(&group.id));
                div()
                    .flex_none()
                    .pb(px(2.0))
                    .flex()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(header))
                    .when_some(count, |row, (hits, total)| {
                        row.child(
                            div()
                                .flex_none()
                                .pr(px(6.0))
                                .text_size(px(11.5))
                                .text_color(p::quiet_text())
                                .child(format!("{hits}/{total}")),
                        )
                    })
                    .into_any_element()
            }
            SidebarRow::SessionGroupHeader { group, collapsed } => div()
                .flex_none()
                .pb(px(2.0))
                .child(self.sidebar_session_group_header(group, *collapsed, cx))
                .into_any_element(),
            SidebarRow::Session {
                task,
                origin,
                pinned,
                nesting,
                running_delegations,
                ..
            } => {
                let placement = SidebarSessionRowPlacement {
                    pinned: *pinned,
                    nesting: *nesting,
                    running_delegations: *running_delegations,
                };
                if let Some(results) = results.as_ref() {
                    self.sidebar_search_result(task, placement, index, results, cx)
                } else {
                    self.sidebar_session_row(
                        task,
                        placement,
                        origin
                            .as_ref()
                            .and_then(|origin| self.sidebar_origin_label(origin, cx)),
                        index,
                        cx,
                    )
                }
            }

            SidebarRow::SessionFold {
                key,
                hidden_count,
                unfolded,
            } => self.sidebar_session_fold_row(*key, *hidden_count, *unfolded, cx),
            SidebarRow::Empty(key) => {
                let label = match key {
                    SidebarEmptyKey::Section(SidebarSection::Projects) => {
                        self.text(T::NoProjectsYet)
                    }
                    SidebarEmptyKey::SessionsUnavailable => "Sessions unavailable",
                    SidebarEmptyKey::NoMatches => self.text(T::SidebarNoMatches),
                    SidebarEmptyKey::Project(_)
                    | SidebarEmptyKey::Section(SidebarSection::Pinned)
                    | SidebarEmptyKey::Section(SidebarSection::Chats)
                    | SidebarEmptyKey::Section(SidebarSection::Sessions) => self.text(T::NoChats),
                };
                sidebar_empty_label(label)
            }
            SidebarRow::DirectoryMap { project_id, row } => self.map_row(*project_id, row, cx),
            SidebarRow::Loading => sidebar_loading_row(),
            SidebarRow::SectionEnd(_) => div().flex_none().h(px(4.0)).into_any_element(),
        };
        let element = match self.sidebar_row_node(row, cx) {
            Some((key, node)) => self.accessible(key, node, element),
            None => element,
        };
        let ancestors = &ancestry[index];
        let started = (!matches!(
            row,
            SidebarRow::Search | SidebarRow::Section { .. } | SidebarRow::SectionEnd(_)
        ))
        .then(|| {
            self.sidebar_group_reveals
                .borrow()
                .latest(|key| ancestors.contains(key))
        })
        .flatten();
        use crate::motion::RevealExt as _;
        let relation = match row {
            SidebarRow::Session { task, .. } => relations.counterparts.get(&task.id).copied(),
            _ => None,
        };
        // The inset is the content's, not the item's: the delegation lines are
        // drawn in the item's own coordinates, the relation marks in the inset.
        div()
            .relative()
            // Only a focused descendant of this row can route Find here.
            // Conversation and editor events never traverse a sidebar row.
            .on_key_down(cx.listener(|shell, event: &KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if event.keystroke.key.eq_ignore_ascii_case("f")
                    && modifiers.secondary(cx)
                    && !modifiers.shift
                    && !modifiers.alt
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    if shell.sidebar_search.open {
                        shell.sidebar_search.reveal.set(true);
                        shell
                            .sidebar_search
                            .input
                            .read(cx)
                            .focus_handle()
                            .focus(window, cx);
                        shell.notify_region(regions::Region::Sidebar, cx);
                    } else {
                        shell.set_sidebar_search(true, window, cx);
                    }
                }
            }))
            .child(div().px(px(SIDEBAR_INSET_X)).child(element).reveal_at(
                started,
                4.0,
                Duration::from_millis(300),
            ))
            .children(
                delegation_lines(
                    &relations.tree,
                    index,
                    relations.selected,
                    SIDEBAR_LEAD,
                    |depth| SIDEBAR_INSET_X + sidebar_lead_x(depth),
                    |height| (height - SIDEBAR_ROW_GAP) / 2.0,
                )
                .map(|lines| lines.absolute().inset_0()),
            )
            .children(
                relation_mark(relation)
                    .map(|mark| mark.left(px(RELATION_MARK_X)).bottom(px(SIDEBAR_ROW_GAP))),
            )
            .into_any_element()
    }
}

/// The accessibility scope of the sidebar's rows.
pub(super) const SIDEBAR_ACCESSIBILITY_SCOPE: &str = "sidebar";

/// A node pressed through the shell's accessibility action for `control`,
/// the same action the control's own press performs.
pub(super) fn routed_node(
    role: accesskit::Role,
    label: impl Into<String>,
    control: String,
) -> super::accessibility::painted::PaintedNode {
    super::accessibility::painted::PaintedNode::pressable(role, label, move |shell, window, cx| {
        shell.perform_accessibility_action(
            crate::accessibility::AccessibilityAction {
                control: control.clone(),
                action: accesskit::Action::Click,
                value: None,
            },
            window,
            cx,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn sidebar_search_reveals_a_collapsed_child_and_esc_restores_the_list(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::shell::test_host::{open_fixture_project, open_window};

        let clock = Rc::new(crate::shell::host::ManualClock::new());
        let (shell, mut view) = open_window(clock, Default::default(), cx);
        let project = open_fixture_project(&shell, &mut view);
        let mut parent = reveal_fixture_task(1, None);
        parent.project_id = project;
        let mut child = reveal_fixture_task(2, Some(1));
        child.project_id = project;
        child.forked_from_title = Some("TestFlight".into());
        view.update(|window, cx| {
            shell.update(cx, |shell, cx| {
                shell.workspace.chrome.left_dock.collapsed = false;
                shell.sessions.update(cx, |sessions, cx| {
                    sessions.list_tasks(vec![parent.clone(), child.clone()], cx);
                });
                shell.collapsed_delegations.insert(parent.id);
                shell.collapsed_projects.insert(project);
                shell.set_sidebar_search(true, window, cx);
                cx.notify();
            });
        });
        view.run_until_parked();
        let directory_inputs = view.update(|_, cx| shell.read(cx).sidebar_rows_fingerprint(cx));
        view.simulate_input("flight");
        view.run_until_parked();
        view.update(|window, cx| {
            let shell = shell.read(cx);
            assert!(shell
                .sidebar_search
                .input
                .read(cx)
                .focus_handle()
                .is_focused(window));
            let rows = shell.sidebar_rows_cached(cx);
            assert_eq!(directory_inputs, shell.sidebar_rows_fingerprint(cx));
            assert!(Rc::ptr_eq(&rows, &shell.sidebar_rows_cached(cx)));
            let results = shell.sidebar_search.results.borrow();
            let results = results.as_ref().unwrap();
            assert_eq!(results.projects[&project], (1, 2));
            assert_eq!(results.hits, HashSet::from([child.id]));
            let branch = rows
                .iter()
                .filter_map(|row| match row {
                    SidebarRow::Session { task, nesting, .. } => Some((task.id, nesting.depth)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(branch, [(parent.id, 0), (child.id, 1)]);
            assert_eq!(shell.sidebar_search_targets().len(), 1);
            assert_eq!(shell.sidebar_listed_tasks(cx).len(), 2);
        });
        view.simulate_keystrokes("escape");
        view.run_until_parked();
        view.update(|_, cx| {
            let shell = shell.read(cx);
            assert!(shell.sidebar_search.open);
            assert_eq!(shell.sidebar_search.input.read(cx).content(), "");
            assert!(shell.sidebar_search.results.borrow().is_none());
            assert!(shell.collapsed_projects.contains(&project));
            assert!(shell.collapsed_delegations.contains(&parent.id));
        });
        view.simulate_keystrokes("escape");
        view.run_until_parked();
        view.update(|_, cx| assert!(!shell.read(cx).sidebar_search.open));

        view.update(|window, cx| {
            shell.update(cx, |shell, cx| shell.set_sidebar_search(true, window, cx));
        });
        view.run_until_parked();
        view.simulate_input("flight");
        view.run_until_parked();
        view.simulate_keystrokes("down enter");
        view.run_until_parked();
        view.update(|_, cx| {
            let shell = shell.read(cx);
            assert_eq!(shell.session_ui.active_task, Some(child.id));
            assert_eq!(shell.sidebar_search.input.read(cx).content(), "flight");
        });
    }

    #[test]
    fn a_sessions_references_are_asked_for_once_per_update_of_the_session() {
        let mut requested = HashMap::new();
        let first = TaskId::from_uuid(Uuid::from_u128(1));
        let second = TaskId::from_uuid(Uuid::from_u128(2));
        let at = chrono::DateTime::<chrono::Utc>::from_timestamp(1_000, 0).unwrap();
        let later = chrono::DateTime::<chrono::Utc>::from_timestamp(2_000, 0).unwrap();

        assert!(relation_refs_due(&mut requested, first, at));
        assert!(!relation_refs_due(&mut requested, first, at));
        // Hovering another row and coming back asks for nothing new.
        assert!(relation_refs_due(&mut requested, second, at));
        assert!(!relation_refs_due(&mut requested, first, at));
        // A changed session may have gained a delegation or a reference.
        assert!(relation_refs_due(&mut requested, first, later));
    }

    #[test]
    fn sidebar_group_projection_visits_each_row_once_and_preserves_header_scope() {
        let project =
            SidebarGroupKey::Project(backend_protocol::ProjectId::from_uuid(Uuid::from_u128(1)));
        let group = SidebarGroupKey::SessionGroup("day".into());
        let section = SidebarGroupKey::Section(SidebarSection::Projects);
        let rows = [
            RowGroupBoundary::Section(SidebarSection::Projects),
            RowGroupBoundary::Group(project.clone()),
            RowGroupBoundary::Other,
            RowGroupBoundary::Group(group.clone()),
            RowGroupBoundary::Other,
            RowGroupBoundary::Section(SidebarSection::Sessions),
            RowGroupBoundary::Other,
        ];
        assert_eq!(
            row_group_ancestry(rows.into_iter()),
            vec![
                vec![section.clone()],
                vec![section.clone()],
                vec![section.clone(), project],
                vec![section.clone()],
                vec![section, group],
                vec![SidebarGroupKey::Section(SidebarSection::Sessions)],
                vec![SidebarGroupKey::Section(SidebarSection::Sessions)]
            ]
        );
        let visits = Cell::new(0);
        let rows = std::iter::repeat_n(RowGroupBoundary::Other, 2049)
            .inspect(|_| visits.set(visits.get() + 1));
        assert_eq!(row_group_ancestry(rows).len(), 2049);
        assert_eq!(
            visits.get(),
            2049,
            "group ancestry is a data projection, never a prefix scan for each visible row"
        );
    }

    #[test]
    fn unchanged_snapshot_has_zero_row_comparisons_during_a_resize_burst() {
        struct Compared(Rc<Cell<usize>>);
        impl PartialEq for Compared {
            fn eq(&self, _: &Self) -> bool {
                self.0.set(self.0.get() + 1);
                true
            }
        }
        let comparisons = Rc::new(Cell::new(0));
        let rows = Rc::new(
            (0..5_000)
                .map(|_| Compared(comparisons.clone()))
                .collect::<Vec<_>>(),
        );
        for _ in 0..241 {
            assert_eq!(sidebar_changed_suffix(&rows, &rows), None);
        }
        assert_eq!(
            comparisons.get(),
            0,
            "An unchanged sidebar must not revisit all 5,000 rows on each pointer move"
        );
    }

    #[test]
    fn reveal_gate_waits_for_rows_and_only_reveals_once_per_focus_change() {
        let mut gate = RevealGate::default();
        assert!(!gate.request(Some("a"), false));
        assert!(gate.request(Some("a"), true));
        assert!(!gate.request(Some("a"), true));
        assert!(!gate.request(Some("b"), false));
        assert!(gate.request(Some("a"), true));
        assert!(!gate.request(None, true));
        assert!(gate.request(Some("a"), true));
    }

    fn reveal_fixture_task(id: u128, delegated_from: Option<u128>) -> backend_protocol::Task {
        let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(500));
        let mut task = optimistic_new_task_row(
            TabId(Uuid::from_u128(id)),
            project_id,
            format!("task {id}"),
            chrono::Utc::now(),
        );
        task.delegated_from_id =
            delegated_from.map(|parent| TaskId::from_uuid(Uuid::from_u128(parent)));
        task
    }

    fn reveal_fixture_session_row(task: &backend_protocol::Task) -> SidebarRow {
        SidebarRow::Session {
            task: Box::new(task.clone()),
            origin: None,
            pinned: false,
            subline: false,
            nesting: SessionNesting::default(),
            running_delegations: 0,
        }
    }

    fn reveal_fixture_project_header(
        tasks: &[backend_protocol::Task],
        collapsed: bool,
    ) -> SidebarRow {
        SidebarRow::ProjectHeader {
            group: SidebarProjectGroup {
                id: tasks[0].project_id,
                name: "project".into(),
                badge_color: None,
                tasks: tasks.to_vec(),
            },
            collapsed,
        }
    }

    #[test]
    fn reveal_row_is_the_open_sessions_own_row_when_it_is_listed() {
        let lead = reveal_fixture_task(1, None);
        let worker = reveal_fixture_task(2, Some(1));
        let tasks = [lead.clone(), worker.clone()];
        let rows = [
            reveal_fixture_project_header(&tasks, false),
            reveal_fixture_session_row(&lead),
            reveal_fixture_session_row(&worker),
        ];
        assert_eq!(sidebar_reveal_row(&rows, &tasks, worker.id), Some(2));
    }

    #[test]
    fn reveal_row_falls_back_to_the_collapsed_delegator_hiding_the_session() {
        let lead = reveal_fixture_task(1, None);
        let middle = reveal_fixture_task(2, Some(1));
        let worker = reveal_fixture_task(3, Some(2));
        let tasks = [lead.clone(), middle.clone(), worker.clone()];
        let rows = [
            reveal_fixture_project_header(&tasks, false),
            reveal_fixture_session_row(&lead),
        ];
        assert_eq!(sidebar_reveal_row(&rows, &tasks, worker.id), Some(1));
    }

    #[test]
    fn reveal_row_falls_back_to_the_collapsed_group_header() {
        let other = reveal_fixture_task(9, None);
        let lead = reveal_fixture_task(1, None);
        let worker = reveal_fixture_task(2, Some(1));
        let mut other_project = reveal_fixture_project_header(std::slice::from_ref(&other), false);
        if let SidebarRow::ProjectHeader { group, .. } = &mut other_project {
            group.id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(501));
        }
        let tasks = [other.clone(), lead.clone(), worker.clone()];
        let rows = [
            other_project,
            reveal_fixture_session_row(&other),
            reveal_fixture_project_header(&[lead, worker.clone()], true),
        ];
        assert_eq!(sidebar_reveal_row(&rows, &tasks, worker.id), Some(2));
    }

    #[test]
    fn reveal_row_survives_a_delegation_cycle_and_unlisted_sessions() {
        let a = reveal_fixture_task(1, Some(2));
        let b = reveal_fixture_task(2, Some(1));
        let tasks = [a.clone(), b.clone()];
        assert_eq!(
            sidebar_reveal_row(&[SidebarRow::Loading], &tasks, a.id),
            None
        );
    }

    #[test]
    fn session_row_identity_follows_its_nesting_depth() {
        let tab_id = TabId(Uuid::from_u128(93));
        let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(94));
        let task = optimistic_new_task_row(tab_id, project_id, "Task".into(), chrono::Utc::now());
        let row = |depth| SidebarRow::Session {
            task: Box::new(task.clone()),
            origin: None,
            pinned: false,
            nesting: SessionNesting {
                depth,
                ..SessionNesting::default()
            },
            running_delegations: 0,
            subline: false,
        };
        // Nesting drops the delegation subline, so the row's height changes
        // with its depth and the list has to measure it again.
        assert_ne!(row(0), row(1));
    }

    #[test]
    fn a_continued_row_has_its_subline_without_the_summary_line() {
        let tab_id = TabId(Uuid::from_u128(95));
        let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(96));
        let plain = optimistic_new_task_row(tab_id, project_id, "Task".into(), chrono::Utc::now());
        let row = |task: &backend_protocol::Task, depth| SessionListRow {
            task: task.clone(),
            nesting: SessionNesting {
                depth,
                ..SessionNesting::default()
            },
        };
        let mut continued = plain.clone();
        continued.forked_from_title = Some("Parent".into());
        let mut delegated = plain.clone();
        delegated.delegated_from_title = Some("Lead".into());

        assert!(row_has_subline(&row(&continued, 0), false));
        assert!(row_has_subline(&row(&continued, 1), false));
        assert!(row_has_subline(&row(&delegated, 0), false));
        // Under its delegator the row's position says it.
        assert!(!row_has_subline(&row(&delegated, 1), false));
        assert!(!row_has_subline(&row(&plain, 0), false));
        assert!(row_has_subline(&row(&plain, 0), true));
    }

    #[test]
    fn changed_suffix_preserves_the_stable_prefix() {
        assert_eq!(
            sidebar_changed_suffix(&Rc::new(vec![1, 2, 3, 4]), &Rc::new(vec![1, 2, 8, 9, 10])),
            Some((2..4, 3))
        );
        assert_eq!(
            sidebar_changed_suffix(&Rc::new(vec![1, 2]), &Rc::new(vec![1, 2])),
            None
        );
    }

    #[test]
    fn session_row_identity_ignores_live_metadata() {
        let tab_id = TabId(Uuid::from_u128(91));
        let project_id = backend_protocol::ProjectId::from_uuid(Uuid::from_u128(92));
        let mut before =
            optimistic_new_task_row(tab_id, project_id, "Before".into(), chrono::Utc::now());
        let mut after = before.clone();
        after.title = "After".into();
        after.last_summary = Some("streamed summary".into());
        before.awaiting_input = false;
        after.awaiting_input = true;
        assert_eq!(
            SidebarRow::Session {
                task: Box::new(before),
                origin: None,
                pinned: false,
                subline: false,
                nesting: SessionNesting::default(),
                running_delegations: 0,
            },
            SidebarRow::Session {
                task: Box::new(after),
                origin: None,
                pinned: false,
                subline: false,
                nesting: SessionNesting::default(),
                running_delegations: 2,
            }
        );
    }
}
