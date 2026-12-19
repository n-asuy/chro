//! The left panel's rules (projects-panel.tsx, session-rows.ts,
//! session-grouping.ts, session-leading-marker.tsx, session-subline.ts): the
//! Pinned / Projects / Chats sections, delegation nesting, folding long
//! sections, and what each row shows.
use crate::services::projects::ProjectSummary;
use crate::services::sessions::{MergeState, SessionSummary};
use crate::services::ui_state::{
    ChatOrder, PullRequestFilter, SessionGroupMode, SessionListSection, SessionSortMode,
    SidebarFilters, StatusFilter,
};
use chrono::{DateTime, Local, TimeZone, Utc};
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

/// A session's stored status and live flags as one state. Awaiting input wins
/// over running; an attached run reads as running whatever the status says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunState {
    NeedsInput,
    Running,
    Pending,
    Completed,
    Failed,
    Cancelled,
}

impl RunState {
    pub const GROUP_ORDER: [Self; 6] = [
        Self::NeedsInput,
        Self::Running,
        Self::Pending,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
    ];

    pub fn of(session: &SessionSummary) -> Self {
        if session.awaiting_input {
            return Self::NeedsInput;
        }
        if session.is_running {
            return Self::Running;
        }
        match session.status.as_str() {
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "in_progress" => Self::Running,
            _ => Self::Pending,
        }
    }

    pub const fn status_rank(self) -> u8 {
        match self {
            Self::NeedsInput => 0,
            Self::Running => 1,
            Self::Failed => 2,
            Self::Pending => 3,
            Self::Completed => 4,
            Self::Cancelled => 5,
        }
    }

    pub const fn group_key(self) -> &'static str {
        match self {
            Self::NeedsInput => "status:needs_input",
            Self::Running => "status:running",
            Self::Pending => "status:pending",
            Self::Completed => "status:completed",
            Self::Failed => "status:failed",
            Self::Cancelled => "status:cancelled",
        }
    }

    pub const fn group_label(self) -> &'static str {
        match self {
            Self::NeedsInput => "Needs input",
            Self::Running => "Running",
            Self::Pending => "Pending",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DateBucket {
    Today,
    Yesterday,
    Last7,
    Last30,
    Older,
}

impl DateBucket {
    pub const ORDER: [Self; 5] = [
        Self::Today,
        Self::Yesterday,
        Self::Last7,
        Self::Last30,
        Self::Older,
    ];

    pub fn of(updated_at: DateTime<Utc>, now: DateTime<Utc>) -> Self {
        const DAY_MILLIS: i64 = 86_400_000;
        let updated_millis = updated_at.timestamp_millis();
        let Some(local_now) = Local.timestamp_millis_opt(now.timestamp_millis()).single() else {
            return Self::Older;
        };
        let Some(midnight) = local_now.date_naive().and_hms_opt(0, 0, 0) else {
            return Self::Older;
        };
        let Some(today) = Local
            .from_local_datetime(&midnight)
            .earliest()
            .map(|d| d.timestamp_millis())
        else {
            return Self::Older;
        };
        if updated_millis >= today {
            Self::Today
        } else if updated_millis >= today - DAY_MILLIS {
            Self::Yesterday
        } else if updated_millis >= today - 7 * DAY_MILLIS {
            Self::Last7
        } else if updated_millis >= today - 30 * DAY_MILLIS {
            Self::Last30
        } else {
            Self::Older
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Today => "date:today",
            Self::Yesterday => "date:yesterday",
            Self::Last7 => "date:last7",
            Self::Last30 => "date:last30",
            Self::Older => "date:older",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::Last7 => "Previous 7 days",
            Self::Last30 => "Previous 30 days",
            Self::Older => "Older",
        }
    }
}

pub fn apply_chat_order(sessions: &mut [SessionSummary], order: ChatOrder) {
    if order == ChatOrder::Status {
        sessions.sort_by_key(|s| RunState::of(s).status_rank());
    }
}

pub fn matches_filters(
    filters: &SidebarFilters,
    session: &SessionSummary,
    marker: Option<StatusMarker>,
) -> bool {
    let unread = matches!(
        marker,
        Some(StatusMarker::CompletedUnread | StatusMarker::FailedUnread)
    );
    let state = RunState::of(session);
    let status = filters.status.is_empty()
        || filters.status.iter().any(|status| match status {
            StatusFilter::Unread => unread,
            StatusFilter::NeedsInput => state == RunState::NeedsInput,
            StatusFilter::Running => state == RunState::Running,
            StatusFilter::Failed => state == RunState::Failed,
            StatusFilter::Pending => state == RunState::Pending,
            StatusFilter::Completed => state == RunState::Completed,
        });
    let pr_bucket = match session.merge_state {
        Some(MergeState::Open) => PullRequestFilter::Open,
        Some(MergeState::Merged) => PullRequestFilter::Merged,
        None => PullRequestFilter::None,
    };
    let pull_request = filters.pull_request.is_empty() || filters.pull_request.contains(&pr_bucket);
    let environment = filters.environment.is_empty() || filters.environment.contains("computer");
    status && pull_request && environment
}

/// Leading glyph of a session row; None draws the hollow circle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusMarker {
    Cleaned,
    CompletedUnread,
    FailedUnread,
}

impl StatusMarker {
    /// `quiet`: an automation's session whose last run is not delivered to
    /// the inbox reads as viewed.
    pub fn derive(
        session: &SessionSummary,
        last_viewed_at: Option<DateTime<Utc>>,
        quiet: bool,
    ) -> Option<Self> {
        if session.is_running {
            return None;
        }
        if session.worktree_deleted {
            return Some(Self::Cleaned);
        }
        if session.status != "completed" && session.status != "failed" {
            return None;
        }
        if quiet || last_viewed_at.is_some_and(|at| at >= session.updated_at) {
            return None;
        }
        Some(if session.status == "failed" {
            Self::FailedUnread
        } else {
            Self::CompletedUnread
        })
    }

    /// The desktop's labels (en.ts sessionStatus*).
    pub fn label(self) -> &'static str {
        match self {
            Self::Cleaned => "Workspace cleaned up (restored on your next message)",
            Self::CompletedUnread => "Completed (unread)",
            Self::FailedUnread => "Failed (unread)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Badge {
    Completed,
    Failed,
}

/// What leads a session row: an automation's clock, else (with session icons
/// on) the session's icon, either carrying the unread result on its corner;
/// with icons off the status mark. A reclaimed worktree is always its bullet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LeadingMarker {
    Clock(Option<Badge>),
    Icon(String, Option<Badge>),
    Status(Option<StatusMarker>),
}

impl LeadingMarker {
    pub fn resolve(
        marker: Option<StatusMarker>,
        icon: Option<&str>,
        scheduled: bool,
        shows_icons: bool,
    ) -> Self {
        if marker == Some(StatusMarker::Cleaned) {
            return Self::Status(marker);
        }
        let badge = match marker {
            Some(StatusMarker::CompletedUnread) => Some(Badge::Completed),
            Some(StatusMarker::FailedUnread) => Some(Badge::Failed),
            _ => None,
        };
        if scheduled {
            Self::Clock(badge)
        } else if shows_icons {
            Self::Icon(session_icon(icon).to_owned(), badge)
        } else {
            Self::Status(marker)
        }
    }
}

/// Session icons the titling call picks from (scripts/assets/session-icons.json).
pub const SESSION_ICONS: [&str; 48] = [
    "agent", "search", "pencil", "shield", "flask", "book", "box", "chat", "eye", "bolt",
    "terminal", "globe", "code", "server", "database", "cloud", "phone", "monitor", "browser",
    "branch", "bug", "rocket", "chart", "coin", "cart", "mail", "calendar", "music", "camera",
    "image", "map", "home", "building", "people", "user", "heart", "star", "flag", "leaf", "sun",
    "moon", "key", "lock", "gift", "coffee", "gamepad", "puzzle", "wrench",
];

/// The session's icon when it is one of the set, else the neutral default.
pub fn session_icon(icon: Option<&str>) -> &str {
    match icon {
        Some(name) if SESSION_ICONS.contains(&name) => name,
        _ => "chat",
    }
}

/// The one fact a row shows under its title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subline {
    Note(String),
    Summary(String),
    Forked(String),
    Delegated(String),
    Project(String),
}

impl Subline {
    pub fn derive(
        session: &SessionSummary,
        delegated_from_title: Option<&str>,
        show_project: bool,
        project_name: Option<&str>,
        nested_under_delegator: bool,
    ) -> Option<Self> {
        let present = |text: &Option<String>| text.clone().filter(|t| !t.is_empty());
        if session.is_running {
            if let Some(note) = present(&session.note) {
                return Some(Self::Note(note));
            }
        }
        if let Some(summary) = present(&session.summary) {
            return Some(Self::Summary(summary));
        }
        if let Some(note) = present(&session.note) {
            return Some(Self::Note(note));
        }
        if let Some(forked) = present(&session.forked_from_title) {
            return Some(Self::Forked(forked));
        }
        if let Some(title) = delegated_from_title.filter(|t| !t.is_empty()) {
            if !nested_under_delegator {
                return Some(Self::Delegated(title.to_owned()));
            }
        }
        if show_project {
            if let Some(name) = project_name.filter(|n| !n.is_empty()) {
                return Some(Self::Project(name.to_owned()));
            }
        }
        None
    }

    /// As the desktop renders it (en.ts continuedFrom / delegatedFrom).
    pub fn text(&self) -> String {
        match self {
            Self::Note(text) | Self::Summary(text) | Self::Project(text) => text.clone(),
            Self::Forked(title) => format!("Continued from {title}"),
            Self::Delegated(title) => format!("Delegated from {title}"),
        }
    }
}

/// Compact relative time ("now", "5m", "3h", "2d", "1w", "4mo", "1y"),
/// floor-based like the desktop's relative-time.ts.
pub fn relative_time(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = (now - at).num_seconds().div_euclid(60);
    if minutes < 1 {
        return "now".into();
    }
    if minutes < 60 {
        return format!("{minutes}m");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return format!("{hours}h");
    }
    let days = hours / 24;
    match days {
        0..7 => format!("{days}d"),
        7..30 => format!("{}w", days / 7),
        30..365 => format!("{}mo", days / 30),
        _ => format!("{}y", days / 365),
    }
}

/// One rendered line of a section.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionListRow {
    pub session: SessionSummary,
    /// Nesting level, 0 at the top of the section.
    pub depth: usize,
    pub parent_id: Option<String>,
    /// Sessions nested under this row at any depth, shown or not.
    pub descendant_count: usize,
    /// Whether the nested sessions are shown. False for a leaf.
    pub expanded: bool,
    /// A session hidden under this collapsed row is waiting on the user.
    pub hidden_needs_input: bool,
}

impl SessionListRow {
    pub fn id(&self) -> &str {
        &self.session.id
    }
}

/// Where a delegation tree sits among its siblings: `Root` keeps the
/// delegating session's own position, `Subtree` lifts the tree to its
/// earliest member so active delegated work does not sink under a recency sort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeRank {
    Root,
    Subtree,
}

fn tree_rank(mode: SessionSortMode) -> TreeRank {
    if mode == SessionSortMode::Recent {
        TreeRank::Subtree
    } else {
        TreeRank::Root
    }
}

/// Rows a long section shows before "Show N more".
pub const PREVIEW_LIMIT: usize = 5;

/// A section's sessions (already sorted) as rows. Only a delegation edge
/// nests, and only when the delegator is in the same list; sessions on a
/// delegation cycle stay at the top level.
pub fn build_rows(
    sessions: &[SessionSummary],
    nest: bool,
    collapsed: &HashSet<String>,
    rank: TreeRank,
) -> Vec<SessionListRow> {
    if !nest {
        return sessions
            .iter()
            .map(|s| SessionListRow {
                session: s.clone(),
                depth: 0,
                parent_id: None,
                descendant_count: 0,
                expanded: false,
                hidden_needs_input: false,
            })
            .collect();
    }
    let mut index_of: HashMap<&str, usize> = HashMap::new();
    for (index, session) in sessions.iter().enumerate() {
        index_of.entry(session.id.as_str()).or_insert(index);
    }
    let listed_parent = |session: &SessionSummary| -> Option<usize> {
        session
            .delegated_from_id
            .as_deref()
            .and_then(|p| index_of.get(p).copied())
    };
    let on_cycle = |start: usize| -> bool {
        let mut seen = HashSet::new();
        let mut at = listed_parent(&sessions[start]);
        while let Some(current) = at {
            if current == start {
                return true;
            }
            if !seen.insert(current) {
                return false;
            }
            at = listed_parent(&sessions[current]);
        }
        false
    };
    let mut roots = Vec::new();
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    for (index, session) in sessions.iter().enumerate() {
        match listed_parent(session) {
            Some(parent) if !on_cycle(index) => children.entry(parent).or_default().push(index),
            _ => roots.push(index),
        }
    }
    fn rank_of(
        index: usize,
        rank: TreeRank,
        children: &HashMap<usize, Vec<usize>>,
        cache: &mut HashMap<usize, usize>,
    ) -> usize {
        if let Some(cached) = cache.get(&index) {
            return *cached;
        }
        let value = match rank {
            TreeRank::Root => index,
            TreeRank::Subtree => children
                .get(&index)
                .into_iter()
                .flatten()
                .map(|kid| rank_of(*kid, rank, children, cache))
                .fold(index, usize::min),
        };
        cache.insert(index, value);
        value
    }
    let mut cache = HashMap::new();
    let mut order = |level: &[usize]| -> Vec<usize> {
        let mut level = level.to_vec();
        level.sort_by_key(|index| (rank_of(*index, rank, &children, &mut cache), *index));
        level
    };
    fn descendants(index: usize, children: &HashMap<usize, Vec<usize>>, out: &mut Vec<usize>) {
        for kid in children.get(&index).into_iter().flatten() {
            out.push(*kid);
            descendants(*kid, children, out);
        }
    }
    let mut rows = Vec::new();
    let mut stack: Vec<(usize, usize, Option<String>)> = order(&roots)
        .into_iter()
        .rev()
        .map(|i| (i, 0, None))
        .collect();
    while let Some((index, depth, parent_id)) = stack.pop() {
        let session = &sessions[index];
        let kids = order(children.get(&index).map(Vec::as_slice).unwrap_or(&[]));
        let mut hidden = Vec::new();
        descendants(index, &children, &mut hidden);
        let expanded = !kids.is_empty() && !collapsed.contains(&session.id);
        rows.push(SessionListRow {
            session: session.clone(),
            depth,
            parent_id,
            descendant_count: hidden.len(),
            expanded,
            hidden_needs_input: !expanded
                && hidden
                    .iter()
                    .any(|i| RunState::of(&sessions[*i]) == RunState::NeedsInput),
        });
        if expanded {
            for kid in kids.into_iter().rev() {
                stack.push((kid, depth + 1, Some(session.id.clone())));
            }
        }
    }
    rows
}

/// A section folded to its first rows.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionPreview {
    pub visible: Vec<SessionListRow>,
    /// Rows folded away; 0 means the section is shown in full.
    pub hidden_count: usize,
}

/// Folds a section to its first rows. The focused session and sessions
/// waiting on the user stay visible with the rows they are nested under.
/// Folding applies only when it hides at least two rows. `unheld` sessions
/// belong to the section but the host has not sent them yet: they always
/// count as hidden.
pub fn preview(rows: &[SessionListRow], focused: Option<&str>, unheld: usize) -> SessionPreview {
    let parent_of: HashMap<&str, Option<&str>> = rows
        .iter()
        .map(|r| (r.id(), r.parent_id.as_deref()))
        .collect();
    let mut kept: HashSet<&str> = HashSet::new();
    for (index, row) in rows.iter().enumerate() {
        let keep = index < PREVIEW_LIMIT
            || Some(row.id()) == focused
            || RunState::of(&row.session) == RunState::NeedsInput
            || row.hidden_needs_input;
        if !keep {
            continue;
        }
        let mut id = Some(row.id());
        while let Some(current) = id {
            if !kept.insert(current) {
                break;
            }
            id = parent_of.get(current).copied().flatten();
        }
    }
    let visible: Vec<SessionListRow> = rows
        .iter()
        .filter(|r| kept.contains(r.id()))
        .cloned()
        .collect();
    let hidden = rows.len() - visible.len();
    if hidden < 2 {
        return SessionPreview {
            visible: rows.to_vec(),
            hidden_count: unheld,
        };
    }
    SessionPreview {
        visible,
        hidden_count: hidden + unheld,
    }
}

fn compare_names(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

pub fn sort_sessions(sessions: &[SessionSummary], mode: SessionSortMode) -> Vec<SessionSummary> {
    let mut sorted = sessions.to_vec();
    let title = |s: &SessionSummary| s.title.clone().unwrap_or_default();
    match mode {
        SessionSortMode::Recent => sorted.sort_by_key(|s| std::cmp::Reverse(s.updated_at)),
        SessionSortMode::NameAscending => {
            sorted.sort_by(|a, b| compare_names(&title(a), &title(b)))
        }
        SessionSortMode::NameDescending => {
            sorted.sort_by(|a, b| compare_names(&title(b), &title(a)))
        }
    }
    sorted
}

/// Open projects render as groups even when empty: latest activity first
/// under `Recent` (ties by name), by name otherwise.
pub fn order_projects(
    projects: &[ProjectSummary],
    sessions: &[SessionSummary],
    mode: SessionSortMode,
) -> Vec<ProjectSummary> {
    let mut last: HashMap<&str, DateTime<Utc>> = HashMap::new();
    for session in sessions {
        let entry = last
            .entry(session.project_id.as_str())
            .or_insert(session.updated_at);
        *entry = (*entry).max(session.updated_at);
    }
    let mut ordered = projects.to_vec();
    ordered.sort_by(|a, b| match mode {
        SessionSortMode::Recent => {
            let (la, lb) = (last.get(a.id.as_str()), last.get(b.id.as_str()));
            lb.cmp(&la).then_with(|| compare_names(&a.name, &b.name))
        }
        SessionSortMode::NameAscending => compare_names(&a.name, &b.name),
        SessionSortMode::NameDescending => compare_names(&b.name, &a.name),
    });
    ordered
}

/// The Pinned section's order: a pin waiting on the user first, then
/// failures, then the rest by the most recent pin.
pub fn sort_pinned(
    sessions: &[SessionSummary],
    pins: &HashMap<String, DateTime<Utc>>,
) -> Vec<SessionSummary> {
    let urgency = |s: &SessionSummary| match RunState::of(s) {
        RunState::NeedsInput => 0,
        RunState::Failed => 1,
        _ => 2,
    };
    let mut sorted = sessions.to_vec();
    sorted.sort_by(|a, b| {
        urgency(a)
            .cmp(&urgency(b))
            .then_with(|| pins.get(&b.id).cmp(&pins.get(&a.id)))
    });
    sorted
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectGroup {
    pub project: ProjectSummary,
    pub rows: Vec<SessionListRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionGroup {
    pub key: String,
    pub title: Option<String>,
    pub rows: Vec<SessionListRow>,
}

/// The left panel as rows: Pinned (flat), plus either Projects + Chats (under
/// `SessionGroupMode::Project`) or `groups` under `Sessions` (`Status`, `Date`,
/// `None`). A session belongs when its project is open or a scratch project;
/// pinned sessions leave their group.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SessionListLayout {
    pub group_mode: SessionGroupMode,
    pub filtering: bool,
    pub pinned: Vec<SessionListRow>,
    pub projects: Vec<ProjectGroup>,
    pub chats: Vec<SessionListRow>,
    pub groups: Vec<SessionGroup>,
}

pub struct LayoutInput<'a> {
    pub sessions: &'a [SessionSummary],
    pub open_projects: &'a [ProjectSummary],
    pub scratch_project_ids: &'a BTreeSet<String>,
    pub pins: &'a HashMap<String, DateTime<Utc>>,
    pub viewed_at: &'a HashMap<String, DateTime<Utc>>,
    pub quiet_session_ids: &'a HashSet<String>,
    pub sort_mode: SessionSortMode,
    pub group_mode: SessionGroupMode,
    pub chat_order: ChatOrder,
    pub filters: &'a SidebarFilters,
    pub nest_delegations: bool,
    pub collapsed_delegations: &'a HashSet<String>,
    pub now: DateTime<Utc>,
}

impl SessionListLayout {
    pub fn build(input: LayoutInput<'_>) -> Self {
        let open: HashSet<&str> = input.open_projects.iter().map(|p| p.id.as_str()).collect();
        let all_inbox: Vec<SessionSummary> = input
            .sessions
            .iter()
            .filter(|s| {
                open.contains(s.project_id.as_str())
                    || input.scratch_project_ids.contains(&s.project_id)
            })
            .cloned()
            .collect();
        let filtering = input.filters.is_active();
        let inbox: Vec<SessionSummary> = if filtering {
            all_inbox
                .iter()
                .filter(|s| {
                    let marker = StatusMarker::derive(
                        s,
                        input.viewed_at.get(&s.id).copied(),
                        input.quiet_session_ids.contains(&s.id),
                    );
                    matches_filters(input.filters, s, marker)
                })
                .cloned()
                .collect()
        } else {
            all_inbox.clone()
        };
        let (pinned, unpinned): (Vec<_>, Vec<_>) = inbox
            .iter()
            .cloned()
            .partition(|s| input.pins.contains_key(&s.id));
        let mut unpinned = sort_sessions(&unpinned, input.sort_mode);
        apply_chat_order(&mut unpinned, input.chat_order);
        let rank = if input.chat_order == ChatOrder::Status {
            TreeRank::Root
        } else {
            tree_rank(input.sort_mode)
        };
        let rows = |list: Vec<SessionSummary>| {
            build_rows(
                &list,
                input.nest_delegations,
                input.collapsed_delegations,
                rank,
            )
        };

        let mut projects = Vec::new();
        let mut chats = Vec::new();
        let mut groups = Vec::new();

        match input.group_mode {
            SessionGroupMode::Project => {
                projects = order_projects(
                    &input
                        .open_projects
                        .iter()
                        .filter(|p| !input.scratch_project_ids.contains(&p.id))
                        .cloned()
                        .collect::<Vec<_>>(),
                    &all_inbox,
                    input.sort_mode,
                )
                .into_iter()
                .map(|project| ProjectGroup {
                    rows: rows(
                        unpinned
                            .iter()
                            .filter(|s| s.project_id == project.id)
                            .cloned()
                            .collect(),
                    ),
                    project,
                })
                .filter(|group| !filtering || !group.rows.is_empty())
                .collect();
                chats = rows(
                    unpinned
                        .iter()
                        .filter(|s| input.scratch_project_ids.contains(&s.project_id))
                        .cloned()
                        .collect(),
                );
            }
            SessionGroupMode::None => {
                if !unpinned.is_empty() {
                    groups.push(SessionGroup {
                        key: "all".into(),
                        title: None,
                        rows: rows(unpinned),
                    });
                }
            }
            SessionGroupMode::Status => {
                let mut buckets: HashMap<RunState, Vec<SessionSummary>> = HashMap::new();
                for session in unpinned {
                    buckets
                        .entry(RunState::of(&session))
                        .or_default()
                        .push(session);
                }
                for state in RunState::GROUP_ORDER {
                    if let Some(bucket) = buckets.remove(&state) {
                        groups.push(SessionGroup {
                            key: state.group_key().into(),
                            title: Some(state.group_label().into()),
                            rows: rows(bucket),
                        });
                    }
                }
            }
            SessionGroupMode::Date => {
                let mut buckets: HashMap<DateBucket, Vec<SessionSummary>> = HashMap::new();
                for session in unpinned {
                    buckets
                        .entry(DateBucket::of(session.updated_at, input.now))
                        .or_default()
                        .push(session);
                }
                for bucket in DateBucket::ORDER {
                    if let Some(list) = buckets.remove(&bucket) {
                        groups.push(SessionGroup {
                            key: bucket.key().into(),
                            title: Some(bucket.label().into()),
                            rows: rows(list),
                        });
                    }
                }
            }
        }

        Self {
            group_mode: input.group_mode,
            filtering,
            pinned: build_rows(
                &sort_pinned(&pinned, input.pins),
                false,
                &HashSet::new(),
                TreeRank::Root,
            ),
            projects,
            chats,
            groups,
        }
    }

    /// The count a collapsed section header shows.
    pub fn count(&self, section: SessionListSection) -> usize {
        match section {
            SessionListSection::Pinned => self.pinned.len(),
            SessionListSection::Projects => self.projects.len(),
            SessionListSection::Chats => self.chats.len(),
            SessionListSection::Sessions => self
                .groups
                .iter()
                .map(|g| if g.title.is_none() { g.rows.len() } else { 1 })
                .sum(),
        }
    }

    /// Row ids top to bottom, for the relation connector.
    pub fn visible_order(&self) -> Vec<String> {
        self.pinned
            .iter()
            .chain(self.projects.iter().flat_map(|g| g.rows.iter()))
            .chain(&self.chats)
            .chain(self.groups.iter().flat_map(|g| g.rows.iter()))
            .map(|r| r.session.id.clone())
            .collect()
    }
}

/// The focused session and the sessions it delegated to or was delegated
/// from; empty unless the focus has at least one listed neighbour.
pub fn related_sessions(focus: Option<&str>, sessions: &[SessionSummary]) -> HashSet<String> {
    let Some(focus) = focus else {
        return HashSet::new();
    };
    let Some(focused) = sessions.iter().find(|s| s.id == focus) else {
        return HashSet::new();
    };
    let ids: HashSet<String> = sessions
        .iter()
        .filter(|s| {
            s.id == focus
                || s.delegated_from_id.as_deref() == Some(focus)
                || focused.delegated_from_id.as_deref() == Some(s.id.as_str())
        })
        .map(|s| s.id.clone())
        .collect();
    if ids.len() > 1 {
        ids
    } else {
        HashSet::new()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::services::composer::AgentKind;

    pub fn at(minutes_ago: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_000_000 - minutes_ago * 60, 0).unwrap()
    }

    pub fn session(id: &str, project: &str, title: &str, minutes_ago: i64) -> SessionSummary {
        SessionSummary {
            id: id.into(),
            short_id: id.chars().take(4).collect(),
            project_id: project.into(),
            title: (!title.is_empty()).then(|| title.into()),
            status: "completed".into(),
            is_running: false,
            awaiting_input: false,
            worktree_deleted: false,
            delegated_from_id: None,
            forked_from_title: None,
            note: None,
            summary: None,
            agent: AgentKind::claude_code(),
            last_executor: None,
            model: None,
            branch: None,
            target_branch: None,
            merge_state: None,
            icon: None,
            created_at: at(minutes_ago),
            updated_at: at(minutes_ago),
        }
    }

    fn delegated(mut s: SessionSummary, from: &str) -> SessionSummary {
        s.delegated_from_id = Some(from.into());
        s
    }

    fn ids(rows: &[SessionListRow]) -> Vec<(&str, usize)> {
        rows.iter().map(|r| (r.id(), r.depth)).collect()
    }

    #[test]
    fn markers_follow_the_read_watermark_and_the_icon_setting() {
        let mut s = session("a", "p", "A", 10);
        assert_eq!(
            StatusMarker::derive(&s, None, false),
            Some(StatusMarker::CompletedUnread)
        );
        assert_eq!(StatusMarker::derive(&s, Some(at(5)), false), None);
        assert_eq!(StatusMarker::derive(&s, None, true), None);
        s.status = "failed".into();
        assert_eq!(
            StatusMarker::derive(&s, Some(at(20)), false),
            Some(StatusMarker::FailedUnread)
        );
        s.worktree_deleted = true;
        assert_eq!(
            StatusMarker::derive(&s, None, false),
            Some(StatusMarker::Cleaned)
        );
        s.is_running = true;
        assert_eq!(StatusMarker::derive(&s, None, false), None);

        assert_eq!(
            LeadingMarker::resolve(
                Some(StatusMarker::CompletedUnread),
                Some("rocket"),
                false,
                true
            ),
            LeadingMarker::Icon("rocket".into(), Some(Badge::Completed))
        );
        assert_eq!(
            LeadingMarker::resolve(None, Some("not-an-icon"), false, true),
            LeadingMarker::Icon("chat".into(), None)
        );
        assert_eq!(
            LeadingMarker::resolve(Some(StatusMarker::FailedUnread), None, true, true),
            LeadingMarker::Clock(Some(Badge::Failed))
        );
        assert_eq!(
            LeadingMarker::resolve(Some(StatusMarker::Cleaned), None, true, true),
            LeadingMarker::Status(Some(StatusMarker::Cleaned))
        );
        assert_eq!(
            LeadingMarker::resolve(None, None, false, false),
            LeadingMarker::Status(None)
        );
    }

    #[test]
    fn the_subline_shows_one_fact_in_the_desktop_order() {
        let mut s = session("a", "p", "A", 0);
        assert_eq!(
            Subline::derive(&s, None, true, Some("Shop"), false),
            Some(Subline::Project("Shop".into()))
        );
        assert_eq!(
            Subline::derive(&s, Some("Parent"), false, None, false)
                .unwrap()
                .text(),
            "Delegated from Parent"
        );
        assert_eq!(Subline::derive(&s, Some("Parent"), false, None, true), None);
        s.forked_from_title = Some("Old".into());
        assert_eq!(
            Subline::derive(&s, None, false, None, false)
                .unwrap()
                .text(),
            "Continued from Old"
        );
        s.note = Some("note".into());
        s.summary = Some("summary".into());
        assert_eq!(
            Subline::derive(&s, None, false, None, false),
            Some(Subline::Summary("summary".into()))
        );
        s.is_running = true;
        assert_eq!(
            Subline::derive(&s, None, false, None, false),
            Some(Subline::Note("note".into()))
        );
    }

    #[test]
    fn relative_times_floor_like_the_desktop() {
        let now = at(0);
        assert_eq!(relative_time(at(0), now), "now");
        assert_eq!(relative_time(at(59), now), "59m");
        assert_eq!(relative_time(at(60 * 23), now), "23h");
        assert_eq!(relative_time(at(60 * 24 * 6), now), "6d");
        assert_eq!(relative_time(at(60 * 24 * 14), now), "2w");
        assert_eq!(relative_time(at(60 * 24 * 60), now), "2mo");
        assert_eq!(relative_time(at(60 * 24 * 800), now), "2y");
    }

    #[test]
    fn delegations_nest_under_their_delegator_and_rise_with_their_newest_member() {
        let sessions = vec![
            session("a", "p", "A", 1),
            delegated(session("b", "p", "B", 2), "c"),
            session("c", "p", "C", 3),
            delegated(session("d", "p", "D", 4), "b"),
            // A cycle stays at the top level.
            delegated(session("x", "p", "X", 5), "y"),
            delegated(session("y", "p", "Y", 6), "x"),
        ];
        let rows = build_rows(&sessions, true, &HashSet::new(), TreeRank::Subtree);
        assert_eq!(
            ids(&rows),
            [("a", 0), ("c", 0), ("b", 1), ("d", 2), ("x", 0), ("y", 0)]
        );
        assert_eq!(rows[1].descendant_count, 2);
        assert!(rows[1].expanded);
        let mut waiting = sessions.clone();
        waiting[3].awaiting_input = true;
        let collapsed: HashSet<String> = ["c".to_owned()].into();
        let rows = build_rows(&waiting, true, &collapsed, TreeRank::Root);
        assert_eq!(ids(&rows), [("a", 0), ("c", 0), ("x", 0), ("y", 0)]);
        assert!(rows[1].hidden_needs_input);
        assert_eq!(
            ids(&build_rows(
                &sessions,
                false,
                &HashSet::new(),
                TreeRank::Root
            ))
            .len(),
            6
        );
    }

    #[test]
    fn long_sections_fold_but_keep_the_focus_and_waiting_sessions() {
        let sessions: Vec<_> = (0..9)
            .map(|i| session(&format!("s{i}"), "p", "S", i))
            .collect();
        let rows = build_rows(&sessions, false, &HashSet::new(), TreeRank::Root);
        let folded = preview(&rows, Some("s7"), 0);
        assert_eq!(folded.visible.len(), 6);
        assert_eq!(folded.hidden_count, 3);
        // Hiding a single row does not fold, but unheld rows still count.
        let six = &rows[..6];
        let shown = preview(six, None, 4);
        assert_eq!(shown.visible.len(), 6);
        assert_eq!(shown.hidden_count, 4);
    }

    #[test]
    fn the_layout_splits_pinned_projects_and_chats() {
        let project = |id: &str, name: &str| ProjectSummary {
            id: id.into(),
            name: name.into(),
            path: format!("/{id}"),
            is_git_repository: true,
            badge_color: None,
        };
        let mut failing = session("f", "p1", "F", 30);
        failing.status = "failed".into();
        let sessions = vec![
            session("a", "p1", "A", 5),
            session("b", "p2", "B", 1),
            session("c", "g", "Chat", 2),
            session("closed", "p3", "Closed project", 0),
            failing,
        ];
        let pins: HashMap<String, DateTime<Utc>> =
            [("a".to_owned(), at(1)), ("f".to_owned(), at(100))].into();
        let scratch: BTreeSet<String> = ["g".to_owned()].into();
        let layout = SessionListLayout::build(LayoutInput {
            sessions: &sessions,
            open_projects: &[
                project("p1", "Alpha"),
                project("p2", "Beta"),
                project("p4", "Empty"),
                project("g", "General"),
            ],
            scratch_project_ids: &scratch,
            pins: &pins,
            viewed_at: &HashMap::new(),
            quiet_session_ids: &HashSet::new(),
            sort_mode: SessionSortMode::Recent,
            group_mode: SessionGroupMode::Project,
            chat_order: ChatOrder::Updated,
            filters: &SidebarFilters::default(),
            nest_delegations: false,
            collapsed_delegations: &HashSet::new(),
            now: at(0),
        });
        assert_eq!(ids(&layout.pinned), [("f", 0), ("a", 0)]);
        let groups: Vec<_> = layout
            .projects
            .iter()
            .map(|g| (g.project.id.as_str(), g.rows.len()))
            .collect();
        assert_eq!(groups, [("p2", 1), ("p1", 0), ("p4", 0)]);
        assert_eq!(ids(&layout.chats), [("c", 0)]);
        assert_eq!(layout.count(SessionListSection::Projects), 3);
        assert_eq!(layout.visible_order(), ["f", "a", "b", "c"]);
    }

    #[test]
    fn status_grouping_chat_order_and_filters_follow_the_desktop_rules() {
        let project = |id: &str, name: &str| ProjectSummary {
            id: id.into(),
            name: name.into(),
            path: format!("/{id}"),
            is_git_repository: true,
            badge_color: None,
        };
        let mut waiting = session("w", "p1", "Waiting", 20);
        waiting.awaiting_input = true;
        waiting.merge_state = Some(MergeState::Open);

        let mut running = session("r", "p1", "Running", 15);
        running.is_running = true;

        let mut done_merged = session("m", "p2", "Merged", 5);
        done_merged.merge_state = Some(MergeState::Merged);

        let done_read = session("d", "p1", "Read", 10);

        let sessions = vec![done_merged, done_read, running, waiting];
        let open = [project("p1", "One"), project("p2", "Two")];
        let viewed: HashMap<String, DateTime<Utc>> = [("d".to_owned(), at(0))].into();

        // Status order under flat grouping puts NeedsInput -> Running -> Completed (preserving recency tie).
        let flat = SessionListLayout::build(LayoutInput {
            sessions: &sessions,
            open_projects: &open,
            scratch_project_ids: &BTreeSet::new(),
            pins: &HashMap::new(),
            viewed_at: &viewed,
            quiet_session_ids: &HashSet::new(),
            sort_mode: SessionSortMode::Recent,
            group_mode: SessionGroupMode::None,
            chat_order: ChatOrder::Status,
            filters: &SidebarFilters::default(),
            nest_delegations: false,
            collapsed_delegations: &HashSet::new(),
            now: at(0),
        });
        assert_eq!(flat.count(SessionListSection::Sessions), 4);
        assert_eq!(flat.visible_order(), ["w", "r", "m", "d"]);

        // Status grouping creates named bands in SESSION_STATE_ORDER.
        let by_status = SessionListLayout::build(LayoutInput {
            sessions: &sessions,
            open_projects: &open,
            scratch_project_ids: &BTreeSet::new(),
            pins: &HashMap::new(),
            viewed_at: &viewed,
            quiet_session_ids: &HashSet::new(),
            sort_mode: SessionSortMode::Recent,
            group_mode: SessionGroupMode::Status,
            chat_order: ChatOrder::Updated,
            filters: &SidebarFilters::default(),
            nest_delegations: false,
            collapsed_delegations: &HashSet::new(),
            now: at(0),
        });
        let bands: Vec<_> = by_status
            .groups
            .iter()
            .map(|g| (g.title.as_deref(), g.rows.len()))
            .collect();
        assert_eq!(
            bands,
            [
                (Some("Needs input"), 1),
                (Some("Running"), 1),
                (Some("Completed"), 2),
            ]
        );
        assert_eq!(by_status.count(SessionListSection::Sessions), 3);

        // Filtering by Unread + PR Merged narrows down to only `m` and omits empty project `p1`.
        let mut filters = SidebarFilters::default();
        filters.status.insert(StatusFilter::Unread);
        filters.pull_request.insert(PullRequestFilter::Merged);
        let filtered = SessionListLayout::build(LayoutInput {
            sessions: &sessions,
            open_projects: &open,
            scratch_project_ids: &BTreeSet::new(),
            pins: &HashMap::new(),
            viewed_at: &viewed,
            quiet_session_ids: &HashSet::new(),
            sort_mode: SessionSortMode::Recent,
            group_mode: SessionGroupMode::Project,
            chat_order: ChatOrder::Updated,
            filters: &filters,
            nest_delegations: false,
            collapsed_delegations: &HashSet::new(),
            now: at(0),
        });
        assert!(filtered.filtering);
        assert_eq!(filtered.projects.len(), 1);
        assert_eq!(filtered.projects[0].project.id, "p2");
        assert_eq!(filtered.visible_order(), ["m"]);
    }

    #[test]
    fn relations_need_a_listed_neighbour() {
        let sessions = vec![
            session("a", "p", "A", 0),
            delegated(session("b", "p", "B", 0), "a"),
            session("c", "p", "C", 0),
        ];
        assert_eq!(
            related_sessions(Some("b"), &sessions),
            ["a".to_owned(), "b".to_owned()].into()
        );
        assert!(related_sessions(Some("c"), &sessions).is_empty());
        assert!(related_sessions(None, &sessions).is_empty());
    }
}
