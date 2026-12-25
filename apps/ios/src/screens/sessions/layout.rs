//! The left panel's rules (projects-panel.tsx, session-rows.ts,
//! session-grouping.ts, session-leading-marker.tsx, session-subline.ts): the
//! Pinned / Projects / Chats sections, delegation nesting, folding long
//! sections, and what each row shows.
use crate::services::conversation::Relation;
use crate::services::projects::ProjectSummary;
use crate::services::sessions::{MergeState, SessionSummary};
use crate::services::ui_state::{
    ChatOrder, PullRequestFilter, SessionGroupMode, SessionListSection, SessionSortMode,
    SidebarFilters, StatusFilter,
};
use chrono::{DateTime, Local, TimeZone, Utc};
use std::borrow::Cow;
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
        Self::derive(&session.status, session.is_running, session.awaiting_input)
    }

    pub fn derive(status: &str, is_running: bool, awaiting_input: bool) -> Self {
        if awaiting_input {
            return Self::NeedsInput;
        }
        if is_running {
            return Self::Running;
        }
        match status {
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "in_progress" => Self::Running,
            _ => Self::Pending,
        }
    }

    /// The latest turn ended and no other is at work.
    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    /// What a delegated session's row says of it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NeedsInput => "Needs you",
            Self::Running => "Working",
            Self::Pending => "Pending",
            Self::Completed => "Done",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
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

/// Finished sessions a delegation lists before the rest fold.
pub const FINISHED_SHOWN: usize = 4;

/// Which of a delegation's sessions show: those not finished, and the first
/// finished ones. Folding applies only when it hides at least two.
pub fn fold_finished(finished: &[bool]) -> Vec<bool> {
    let mut seen = 0;
    let shown: Vec<bool> = finished
        .iter()
        .map(|finished| {
            seen += usize::from(*finished);
            !finished || seen <= FINISHED_SHOWN
        })
        .collect();
    if shown.iter().filter(|shown| !**shown).count() < 2 {
        return vec![true; finished.len()];
    }
    shown
}

/// The outcome finished sessions share, else "Finished".
pub fn shared_outcome(states: impl IntoIterator<Item = RunState>) -> &'static str {
    let mut states = states.into_iter();
    match states.next() {
        Some(first) if states.all(|state| state == first) => first.label(),
        _ => "Finished",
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
    /// A session nested under its delegator: how it stands.
    State(RunState),
}

impl Subline {
    /// The relation first: a list is where related sessions are told apart.
    /// `project` is given where the row does not already stand under it.
    pub fn derive(
        session: &SessionSummary,
        delegated_from_title: Option<&str>,
        project: Option<&str>,
        nested_under_delegator: bool,
        show_summary: bool,
    ) -> Option<Self> {
        if nested_under_delegator {
            return Some(Self::State(RunState::of(session)));
        }
        let present = |text: Option<&str>| text.filter(|t| !t.is_empty()).map(str::to_owned);
        let note = || present(session.note.as_deref()).map(Self::Note);
        let activity = || {
            session
                .is_running
                .then(note)
                .flatten()
                .or_else(|| present(session.summary.as_deref()).map(Self::Summary))
                .or_else(note)
        };
        present(session.forked_from_title.as_deref())
            .map(Self::Forked)
            .or_else(|| present(delegated_from_title).map(Self::Delegated))
            .or_else(|| show_summary.then(activity).flatten())
            .or_else(|| present(project).map(Self::Project))
    }

    /// As the desktop renders it (en.ts continuedFrom / delegatedFrom).
    pub fn text(&self) -> String {
        match self {
            Self::Note(text) | Self::Summary(text) | Self::Project(text) => text.clone(),
            Self::Forked(title) => format!("{} {title}", Relation::ContinuedFrom.label()),
            Self::Delegated(title) => format!("{} {title}", Relation::DelegatedFrom.label()),
            Self::State(state) => state.label().to_owned(),
        }
    }

    /// The relation the line names, drawn with its mark and colour.
    pub fn relation(&self) -> Option<Relation> {
        match self {
            Self::Forked(_) => Some(Relation::ContinuedFrom),
            Self::Delegated(_) => Some(Relation::DelegatedFrom),
            _ => None,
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

/// The phone's clock for today, else how long ago (`2d`).
pub fn recent_time(at: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let (local, today) = (at.with_timezone(&Local), now.with_timezone(&Local));
    if local.date_naive() == today.date_naive() {
        local.format("%-H:%M").to_string()
    } else {
        relative_time(at, now)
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
    /// Sessions nested under this row at any depth that wait on the user.
    pub waiting_descendants: usize,
    /// Lines under this row for the delegations whose last shown session it is.
    pub tails: Vec<DelegationTail>,
}

/// Ends a delegation that folds finished sessions: shows them, or folds them again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelegationTail {
    pub parent_id: String,
    /// Nesting level of the sessions it ends.
    pub depth: usize,
    /// Sessions folded away and the outcome they share; None once they are shown.
    pub folded: Option<(usize, &'static str)>,
}

impl DelegationTail {
    pub fn label(&self) -> String {
        match self.folded {
            Some((count, outcome)) => format!("{count} more · {outcome}"),
            None => "Show fewer".to_owned(),
        }
    }
}

impl SessionListRow {
    pub fn id(&self) -> &str {
        &self.session.id
    }

    /// A session hidden under this collapsed row is waiting on the user.
    pub fn hides_waiting(&self) -> bool {
        !self.expanded && self.waiting_descendants > 0
    }
}

/// How delegations nest: the delegators whose sessions are hidden, and those
/// that show every finished session.
#[derive(Clone, Copy)]
pub struct Nesting<'a> {
    pub collapsed: &'a HashSet<String>,
    pub unfolded: &'a HashSet<String>,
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

/// A section's sessions (already sorted) as rows, flat without `nesting`. Only
/// a delegation edge nests, and only when the delegator is in the same list;
/// sessions on a delegation cycle stay at the top level.
pub fn build_rows(
    sessions: &[SessionSummary],
    nesting: Option<Nesting<'_>>,
    rank: TreeRank,
) -> Vec<SessionListRow> {
    let Some(nesting) = nesting else {
        return sessions
            .iter()
            .map(|s| SessionListRow {
                session: s.clone(),
                depth: 0,
                parent_id: None,
                descendant_count: 0,
                expanded: false,
                waiting_descendants: 0,
                tails: Vec::new(),
            })
            .collect();
    };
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
    let hidden_of = |index: usize| {
        let mut nested = Vec::new();
        descendants(index, &children, &mut nested);
        nested
    };
    enum Line {
        Session(usize, usize, Option<String>),
        Tail(DelegationTail),
    }
    let mut rows: Vec<SessionListRow> = Vec::new();
    let mut stack: Vec<Line> = order(&roots)
        .into_iter()
        .rev()
        .map(|i| Line::Session(i, 0, None))
        .collect();
    while let Some(line) = stack.pop() {
        let (index, depth, parent_id) = match line {
            Line::Session(index, depth, parent_id) => (index, depth, parent_id),
            Line::Tail(tail) => {
                rows.last_mut()
                    .expect("a tail follows its delegation")
                    .tails
                    .push(tail);
                continue;
            }
        };
        let session = &sessions[index];
        let kids = order(children.get(&index).map(Vec::as_slice).unwrap_or(&[]));
        let nested = hidden_of(index);
        let state = |i: &usize| RunState::of(&sessions[*i]);
        let expanded = !kids.is_empty() && !nesting.collapsed.contains(&session.id);
        rows.push(SessionListRow {
            session: session.clone(),
            depth,
            parent_id,
            descendant_count: nested.len(),
            expanded,
            waiting_descendants: nested
                .iter()
                .filter(|i| state(i) == RunState::NeedsInput)
                .count(),
            tails: Vec::new(),
        });
        if !expanded {
            continue;
        }
        // A session is finished here once everything it delegated is too.
        let finished: Vec<bool> = kids
            .iter()
            .map(|kid| {
                state(kid).is_finished() && hidden_of(*kid).iter().all(|i| state(i).is_finished())
            })
            .collect();
        let shown = fold_finished(&finished);
        let folded: Vec<usize> = kids
            .iter()
            .zip(&shown)
            .filter_map(|(kid, shown)| (!shown).then_some(*kid))
            .collect();
        let unfolded = nesting.unfolded.contains(&session.id);
        if !folded.is_empty() {
            stack.push(Line::Tail(DelegationTail {
                parent_id: session.id.clone(),
                depth: depth + 1,
                folded: (!unfolded)
                    .then(|| (folded.len(), shared_outcome(folded.iter().map(state)))),
            }));
        }
        for (kid, shown) in kids.into_iter().zip(shown).rev() {
            if shown || unfolded {
                stack.push(Line::Session(kid, depth + 1, Some(session.id.clone())));
            }
        }
    }
    rows
}

/// A section folded to its first rows.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionPreview<'a> {
    pub visible: Cow<'a, [SessionListRow]>,
    /// Rows folded away; 0 means the section is shown in full.
    pub hidden_count: usize,
}

/// Folds a section to its first rows. The focused session and sessions
/// waiting on the user stay visible with the rows they are nested under.
/// Folding applies only when it hides at least two rows. `unheld` sessions
/// belong to the section but the host has not sent them yet: they always
/// count as hidden.
pub fn preview<'a>(
    rows: &'a [SessionListRow],
    focused: Option<&str>,
    unheld: usize,
) -> SessionPreview<'a> {
    let full = SessionPreview {
        visible: Cow::Borrowed(rows),
        hidden_count: unheld,
    };
    if rows.len() <= PREVIEW_LIMIT + 1 {
        return full;
    }
    let parent_of: HashMap<&str, Option<&str>> = rows
        .iter()
        .map(|r| (r.id(), r.parent_id.as_deref()))
        .collect();
    let mut kept: HashSet<&str> = HashSet::new();
    for (index, row) in rows.iter().enumerate() {
        let keep = index < PREVIEW_LIMIT
            || Some(row.id()) == focused
            || RunState::of(&row.session) == RunState::NeedsInput
            || row.hides_waiting();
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
    let hidden = rows.iter().filter(|r| !kept.contains(r.id())).count();
    if hidden < 2 {
        return full;
    }
    let visible = rows
        .iter()
        .filter(|r| kept.contains(r.id()))
        .cloned()
        .collect();
    SessionPreview {
        visible: Cow::Owned(visible),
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
    /// None lists delegated sessions like any other.
    pub nesting: Option<Nesting<'a>>,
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
        let rows = |list: Vec<SessionSummary>| build_rows(&list, input.nesting, rank);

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
            pinned: build_rows(&sort_pinned(&pinned, input.pins), None, TreeRank::Root),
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

    fn rows(&self) -> impl Iterator<Item = &SessionListRow> {
        self.pinned
            .iter()
            .chain(self.projects.iter().flat_map(|g| g.rows.iter()))
            .chain(&self.chats)
            .chain(self.groups.iter().flat_map(|g| g.rows.iter()))
    }

    /// Each delegator with the sessions listed directly under it, for the
    /// lines between them.
    pub fn delegations(&self) -> Vec<(String, Vec<String>)> {
        let mut trees: Vec<(String, Vec<String>)> = Vec::new();
        for row in self.rows() {
            let Some(parent) = &row.parent_id else {
                continue;
            };
            match trees.iter_mut().find(|(id, _)| id == parent) {
                Some((_, kids)) => kids.push(row.session.id.clone()),
                None => trees.push((parent.clone(), vec![row.session.id.clone()])),
            }
        }
        trees
    }

    /// The rows of `related`, top to bottom, for the line that joins them.
    /// None where nesting already joins them: at most one stands on its own.
    pub fn apart(&self, related: &HashSet<String>) -> Vec<String> {
        let rows: Vec<_> = self.rows().filter(|r| related.contains(r.id())).collect();
        if rows.iter().filter(|r| r.depth == 0).count() < 2 {
            return Vec::new();
        }
        rows.into_iter().map(|r| r.session.id.clone()).collect()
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

    fn order(layout: &SessionListLayout) -> Vec<&str> {
        layout.rows().map(SessionListRow::id).collect()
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
    fn the_subline_names_the_relation_before_what_the_agent_said() {
        let mut s = session("a", "p", "A", 0);
        let line = |s: &SessionSummary, parent, project, nested, summary| {
            Subline::derive(s, parent, project, nested, summary).map(|line| line.text())
        };
        let shown = |s: &SessionSummary| line(s, None, Some("Shop"), false, true).unwrap();
        assert_eq!(shown(&s), "Shop");
        assert_eq!(line(&s, None, None, false, true), None);
        s.note = Some("note".into());
        assert_eq!(shown(&s), "note");
        s.summary = Some("summary".into());
        assert_eq!(shown(&s), "summary");
        s.is_running = true;
        assert_eq!(shown(&s), "note", "what the agent is at now");
        assert_eq!(line(&s, None, Some("Shop"), false, false).unwrap(), "Shop");
        assert_eq!(
            line(&s, Some("Parent"), None, false, false).unwrap(),
            "Delegated from Parent"
        );
        assert_eq!(
            line(&s, Some("Parent"), None, true, true).unwrap(),
            "Working"
        );
        s.forked_from_title = Some("Old".into());
        assert_eq!(shown(&s), "Continued from Old");
        assert_eq!(
            Subline::derive(&s, None, None, false, true).and_then(|line| line.relation()),
            Some(Relation::ContinuedFrom)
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
    fn a_time_of_today_reads_as_the_clock_and_an_older_one_as_its_age() {
        let noon = Local
            .with_ymd_and_hms(2026, 12, 23, 12, 0, 0)
            .unwrap()
            .with_timezone(&Utc);
        let hours = chrono::TimeDelta::hours;
        assert_eq!(recent_time(noon - hours(4), noon), "8:00");
        assert_eq!(recent_time(noon - hours(13), noon), "13h");
        assert_eq!(recent_time(noon - hours(48), noon), "2d");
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
        let none = HashSet::new();
        let nesting = |collapsed| {
            Some(Nesting {
                collapsed,
                unfolded: &none,
            })
        };
        let rows = build_rows(&sessions, nesting(&none), TreeRank::Subtree);
        assert_eq!(
            ids(&rows),
            [("a", 0), ("c", 0), ("b", 1), ("d", 2), ("x", 0), ("y", 0)]
        );
        assert_eq!(rows[1].descendant_count, 2);
        assert!(rows[1].expanded);
        let mut waiting = sessions.clone();
        waiting[3].awaiting_input = true;
        let collapsed: HashSet<String> = ["c".to_owned()].into();
        let rows = build_rows(&waiting, nesting(&collapsed), TreeRank::Root);
        assert_eq!(ids(&rows), [("a", 0), ("c", 0), ("x", 0), ("y", 0)]);
        assert!(rows[1].hides_waiting());
        let open = build_rows(&waiting, nesting(&none), TreeRank::Root);
        assert_eq!(open[1].waiting_descendants, 1, "said while they show too");
        assert!(!open[1].hides_waiting());
        assert_eq!(build_rows(&sessions, None, TreeRank::Root).len(), 6);
    }

    #[test]
    fn finished_delegations_fold_past_the_first_ones_and_unfold() {
        let mut sessions = vec![session("lead", "p", "Lead", 0)];
        for n in 0..8 {
            sessions.push(delegated(
                session(&format!("k{n}"), "p", "K", 10 + n),
                "lead",
            ));
        }
        sessions[7].is_running = true;
        let none = HashSet::new();
        let unfolded: HashSet<String> = ["lead".to_owned()].into();
        let rows = |unfolded| {
            let nesting = Nesting {
                collapsed: &none,
                unfolded,
            };
            build_rows(&sessions, Some(nesting), TreeRank::Root)
        };
        let folded = rows(&none);
        let shown: Vec<&str> = folded.iter().map(SessionListRow::id).collect();
        assert_eq!(shown, ["lead", "k0", "k1", "k2", "k3", "k6"]);
        assert_eq!(folded[0].descendant_count, 8);
        let tails: Vec<String> = folded
            .iter()
            .flat_map(|r| r.tails.iter().map(DelegationTail::label))
            .collect();
        assert_eq!(tails, ["3 more · Done"]);
        assert_eq!(folded[5].tails.len(), 1, "under the last shown session");
        let all = rows(&unfolded);
        assert_eq!(all.len(), 9);
        assert_eq!(all[8].tails[0].label(), "Show fewer");
    }

    #[test]
    fn a_single_finished_session_is_not_folded_and_mixed_outcomes_read_as_finished() {
        assert_eq!(fold_finished(&[true; 5]), [true; 5]);
        assert_eq!(
            fold_finished(&[true, true, false, true, true, true, true]),
            [true, true, true, true, true, false, false]
        );
        use RunState::*;
        assert_eq!(shared_outcome([Cancelled, Cancelled]), "Cancelled");
        assert_eq!(shared_outcome([Completed, Failed]), "Finished");
    }

    #[test]
    fn long_sections_fold_but_keep_the_focus_and_waiting_sessions() {
        let sessions: Vec<_> = (0..9)
            .map(|i| session(&format!("s{i}"), "p", "S", i))
            .collect();
        let rows = build_rows(&sessions, None, TreeRank::Root);
        let folded = preview(&rows, Some("s7"), 0);
        assert_eq!(folded.visible.len(), 6);
        assert_eq!(folded.hidden_count, 3);
        // Hiding a single row does not fold, but unheld rows still count.
        let six = &rows[..6];
        let shown = preview(six, None, 4);
        assert!(matches!(shown.visible, Cow::Borrowed(_)));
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
            nesting: None,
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
        assert_eq!(order(&layout), ["f", "a", "b", "c"]);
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
            nesting: None,
            now: at(0),
        });
        assert_eq!(flat.count(SessionListSection::Sessions), 4);
        assert_eq!(order(&flat), ["w", "r", "m", "d"]);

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
            nesting: None,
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
            nesting: None,
            now: at(0),
        });
        assert!(filtered.filtering);
        assert_eq!(filtered.projects.len(), 1);
        assert_eq!(filtered.projects[0].project.id, "p2");
        assert_eq!(order(&filtered), ["m"]);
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

    #[test]
    fn a_line_joins_a_delegator_to_its_sessions_and_the_focus_only_where_nesting_does_not() {
        let sessions = vec![
            session("a", "p", "A", 0),
            delegated(session("b", "p", "B", 1), "a"),
            delegated(session("c", "p", "C", 2), "a"),
        ];
        let related = related_sessions(Some("a"), &sessions);
        let none = HashSet::new();
        let layout = |nesting| SessionListLayout {
            chats: build_rows(&sessions, nesting, TreeRank::Root),
            ..SessionListLayout::default()
        };
        let nested = layout(Some(Nesting {
            collapsed: &none,
            unfolded: &none,
        }));
        assert_eq!(
            nested.delegations(),
            [("a".to_owned(), vec!["b".to_owned(), "c".to_owned()])]
        );
        assert!(nested.apart(&related).is_empty());
        let flat = layout(None);
        assert!(flat.delegations().is_empty());
        assert_eq!(flat.apart(&related), ["a", "b", "c"]);
    }
}
