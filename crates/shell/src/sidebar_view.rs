//! What the left panel shows, in what order, and which sessions it keeps:
//! the choices made in its customize menu. Each is persisted in the UI state;
//! a missing or unreadable value falls back to the default.

use std::collections::{BTreeSet, HashMap, HashSet};

use backend_protocol::{ProjectId, SessionMergeState, Task, TaskId};
use serde_json::{Map, Value};

use crate::remote_hosts::LocationLabel;
use crate::session_grouping::SessionState;

pub const SHOW_STORAGE_KEY: &str = "workspace-layout:sidebar-show:v1";
pub const CHAT_ORDER_STORAGE_KEY: &str = "workspace-layout:sidebar-chat-order:v1";
pub const FILTERS_STORAGE_KEY: &str = "workspace-layout:sidebar-filters:v1";

/// A detail a session row can show or leave out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShowOption {
    UpdatedTime,
    PullRequest,
    Environment,
    Branch,
    Summary,
}

impl ShowOption {
    pub const ALL: [Self; 5] = [
        Self::UpdatedTime,
        Self::PullRequest,
        Self::Environment,
        Self::Branch,
        Self::Summary,
    ];

    const fn storage_key(self) -> &'static str {
        match self {
            Self::UpdatedTime => "updated-time",
            Self::PullRequest => "pull-request",
            Self::Environment => "environment",
            Self::Branch => "branch",
            Self::Summary => "summary",
        }
    }

    /// A one-line row is the default: the time, the pull request and where the
    /// session runs fit beside the title; the branch and the summary line do not.
    const fn default_shown(self) -> bool {
        matches!(
            self,
            Self::UpdatedTime | Self::PullRequest | Self::Environment
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ShowOptions {
    pub updated_time: bool,
    pub pull_request: bool,
    pub environment: bool,
    pub branch: bool,
    pub summary: bool,
}

impl Default for ShowOptions {
    fn default() -> Self {
        Self {
            updated_time: ShowOption::UpdatedTime.default_shown(),
            pull_request: ShowOption::PullRequest.default_shown(),
            environment: ShowOption::Environment.default_shown(),
            branch: ShowOption::Branch.default_shown(),
            summary: ShowOption::Summary.default_shown(),
        }
    }
}

impl ShowOptions {
    pub fn get(&self, option: ShowOption) -> bool {
        match option {
            ShowOption::UpdatedTime => self.updated_time,
            ShowOption::PullRequest => self.pull_request,
            ShowOption::Environment => self.environment,
            ShowOption::Branch => self.branch,
            ShowOption::Summary => self.summary,
        }
    }

    pub fn toggled(mut self, option: ShowOption) -> Self {
        let slot = match option {
            ShowOption::UpdatedTime => &mut self.updated_time,
            ShowOption::PullRequest => &mut self.pull_request,
            ShowOption::Environment => &mut self.environment,
            ShowOption::Branch => &mut self.branch,
            ShowOption::Summary => &mut self.summary,
        };
        *slot = !*slot;
        self
    }

    pub fn to_value(self) -> Value {
        Value::Object(
            ShowOption::ALL
                .into_iter()
                .map(|option| {
                    (
                        option.storage_key().to_owned(),
                        Value::Bool(self.get(option)),
                    )
                })
                .collect(),
        )
    }
}

pub fn read_show(ui_state: &Map<String, Value>) -> ShowOptions {
    let stored = ui_state.get(SHOW_STORAGE_KEY).and_then(Value::as_object);
    let pick = |option: ShowOption| {
        stored
            .and_then(|stored| stored.get(option.storage_key()))
            .and_then(Value::as_bool)
            .unwrap_or_else(|| option.default_shown())
    };
    ShowOptions {
        updated_time: pick(ShowOption::UpdatedTime),
        pull_request: pick(ShowOption::PullRequest),
        environment: pick(ShowOption::Environment),
        branch: pick(ShowOption::Branch),
        summary: pick(ShowOption::Summary),
    }
}

/// A submenu of the session list's customize menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CustomizeSubmenu {
    Grouping,
    Ordering,
    Show,
    Status,
    PullRequest,
    Environment,
}

/// How sessions are ordered inside a group.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ChatOrder {
    /// The sidebar's sort: most recent activity first, or by name.
    #[default]
    Updated,
    /// What needs the user first, then what runs, then the rest; each kept in
    /// the sidebar's sort.
    Status,
}

impl ChatOrder {
    pub const ALL: [Self; 2] = [Self::Updated, Self::Status];

    pub const fn storage_value(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Status => "status",
        }
    }
}

pub fn read_chat_order(ui_state: &Map<String, Value>) -> ChatOrder {
    match ui_state.get(CHAT_ORDER_STORAGE_KEY).and_then(Value::as_str) {
        Some("status") => ChatOrder::Status,
        _ => ChatOrder::Updated,
    }
}

fn state_rank(state: SessionState) -> u8 {
    match state {
        SessionState::NeedsInput => 0,
        SessionState::Running => 1,
        SessionState::Failed => 2,
        SessionState::Pending => 3,
        SessionState::Completed => 4,
        SessionState::Cancelled => 5,
    }
}

/// Reorder `tasks` for `order`. The sort is stable, so the incoming order
/// (the sidebar's sort) breaks ties.
pub fn apply_chat_order(
    tasks: &mut [Task],
    order: ChatOrder,
    activity: impl Fn(&Task) -> crate::session_run_state::SessionActivity,
) {
    if order == ChatOrder::Status {
        tasks.sort_by_key(|task| {
            state_rank(crate::session_grouping::session_state_of(activity(task)))
        });
    }
}

/// A status a session can be filtered by. Unread is a status of its own: a
/// finished session the user has not opened since it changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum StatusFilter {
    NeedsInput,
    Running,
    Unread,
    Failed,
    Pending,
    Completed,
}

impl StatusFilter {
    pub const ALL: [Self; 6] = [
        Self::NeedsInput,
        Self::Running,
        Self::Unread,
        Self::Failed,
        Self::Pending,
        Self::Completed,
    ];

    const fn storage_value(self) -> &'static str {
        match self {
            Self::NeedsInput => "needs-input",
            Self::Running => "running",
            Self::Unread => "unread",
            Self::Failed => "failed",
            Self::Pending => "pending",
            Self::Completed => "completed",
        }
    }

    fn from_storage_value(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|status| status.storage_value() == value)
    }
}

/// Where a session's pull request stands, for filtering.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PullRequestFilter {
    Open,
    Merged,
    None,
}

impl PullRequestFilter {
    pub const ALL: [Self; 3] = [Self::Open, Self::Merged, Self::None];

    const fn storage_value(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Merged => "merged",
            Self::None => "none",
        }
    }

    fn from_storage_value(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|state| state.storage_value() == value)
    }

    fn of(merge: Option<SessionMergeState>) -> Self {
        match merge {
            Some(SessionMergeState::Open) => Self::Open,
            Some(SessionMergeState::Merged) => Self::Merged,
            Some(SessionMergeState::Unknown) | None => Self::None,
        }
    }
}

/// The stable key of where a session runs, as stored in a filter.
pub fn environment_key(location: &LocationLabel) -> String {
    match location {
        LocationLabel::Computer => "computer".into(),
        LocationLabel::Cloud => "cloud".into(),
        LocationLabel::Host(name) => format!("host:{name}"),
    }
}

/// What a filter looks at in one session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterFacts {
    pub state: SessionState,
    pub unread: bool,
    pub merge: Option<SessionMergeState>,
    pub environment: String,
}

/// The sessions the left panel keeps. An empty dimension keeps everything;
/// a session passes a dimension when it matches any value picked there, and
/// it is kept when it passes every dimension.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SidebarFilters {
    pub status: BTreeSet<StatusFilter>,
    pub pull_request: BTreeSet<PullRequestFilter>,
    pub environment: BTreeSet<String>,
}

impl SidebarFilters {
    pub fn is_active(&self) -> bool {
        !(self.status.is_empty() && self.pull_request.is_empty() && self.environment.is_empty())
    }

    pub fn matches(&self, facts: &FilterFacts) -> bool {
        let status = self.status.is_empty()
            || self.status.iter().any(|status| match status {
                StatusFilter::Unread => facts.unread,
                StatusFilter::NeedsInput => facts.state == SessionState::NeedsInput,
                StatusFilter::Running => facts.state == SessionState::Running,
                StatusFilter::Failed => facts.state == SessionState::Failed,
                StatusFilter::Pending => facts.state == SessionState::Pending,
                StatusFilter::Completed => facts.state == SessionState::Completed,
            });
        let pull_request = self.pull_request.is_empty()
            || self
                .pull_request
                .contains(&PullRequestFilter::of(facts.merge));
        let environment =
            self.environment.is_empty() || self.environment.contains(&facts.environment);
        status && pull_request && environment
    }

    pub fn toggle_status(&mut self, status: StatusFilter) {
        toggle(&mut self.status, status);
    }

    pub fn toggle_pull_request(&mut self, state: PullRequestFilter) {
        toggle(&mut self.pull_request, state);
    }

    pub fn toggle_environment(&mut self, key: String) {
        toggle(&mut self.environment, key);
    }

    pub fn to_value(&self) -> Value {
        let list =
            |values: Vec<String>| Value::Array(values.into_iter().map(Value::String).collect());
        Value::Object(Map::from_iter([
            (
                "status".to_owned(),
                list(
                    self.status
                        .iter()
                        .map(|s| s.storage_value().into())
                        .collect(),
                ),
            ),
            (
                "pull-request".to_owned(),
                list(
                    self.pull_request
                        .iter()
                        .map(|s| s.storage_value().into())
                        .collect(),
                ),
            ),
            (
                "environment".to_owned(),
                list(self.environment.iter().cloned().collect()),
            ),
        ]))
    }
}

fn toggle<T: Ord>(set: &mut BTreeSet<T>, value: T) {
    if !set.remove(&value) {
        set.insert(value);
    }
}

pub fn read_filters(ui_state: &Map<String, Value>) -> SidebarFilters {
    let Some(stored) = ui_state.get(FILTERS_STORAGE_KEY).and_then(Value::as_object) else {
        return SidebarFilters::default();
    };
    let strings = |field: &str| {
        stored
            .get(field)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    SidebarFilters {
        status: strings("status")
            .iter()
            .filter_map(|value| StatusFilter::from_storage_value(value))
            .collect(),
        pull_request: strings("pull-request")
            .iter()
            .filter_map(|value| PullRequestFilter::from_storage_value(value))
            .collect(),
        environment: strings("environment").into_iter().collect(),
    }
}

/// A transient projection of the sidebar's loaded groups. The edge list,
/// inbox and persisted preferences never see the query or expanded branches.
#[derive(Default)]
pub(crate) struct SidebarMatches {
    pub query: String,
    pub hits: HashSet<TaskId>,
    pub projects: HashMap<ProjectId, (usize, usize)>,
    pub children: HashMap<TaskId, usize>,
}

fn normalized(text: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    text.nfkc().flat_map(char::to_lowercase).collect()
}

impl SidebarMatches {
    pub fn new(query: &str) -> Self {
        Self {
            query: normalized(query.trim()),
            ..Self::default()
        }
    }

    pub fn contains(&self, text: &str) -> bool {
        self.query.is_empty() || normalized(text).contains(&self.query)
    }

    /// Only the ancestors in this group form a branch. Each ancestor enters
    /// the kept set at most once, including with cyclic delegation data.
    pub fn narrow(
        &mut self,
        tasks: &mut Vec<Task>,
        project_hits: &HashSet<ProjectId>,
        accepts: impl Fn(&Task) -> bool,
    ) {
        let mut parents = HashMap::new();
        let mut keep = HashSet::new();
        let mut pending = Vec::new();
        for task in tasks.iter() {
            if let Some(parent) = task.delegated_from_id {
                parents.insert(task.id, parent);
                *self.children.entry(parent).or_default() += 1;
            }
            if (project_hits.contains(&task.project_id)
                || self.contains(&task.title)
                || task
                    .forked_from_title
                    .as_deref()
                    .is_some_and(|title| self.contains(title)))
                && accepts(task)
            {
                self.hits.insert(task.id);
                keep.insert(task.id);
                pending.push(task.id);
            }
        }
        while let Some(id) = pending.pop() {
            if let Some(&parent) = parents.get(&id) {
                if keep.insert(parent) {
                    pending.push(parent);
                }
            }
        }
        tasks.retain(|task| keep.contains(&task.id));
    }

    /// Only painted labels need source byte ranges. A normalized grapheme
    /// may expand (a ligature) or shrink (a full-width Latin character).
    pub fn ranges(&self, text: &str) -> Vec<std::ops::Range<usize>> {
        use unicode_segmentation::UnicodeSegmentation;
        if self.query.is_empty() {
            return Vec::new();
        }
        let mut folded = String::new();
        let mut source = Vec::new();
        for (start, grapheme) in text.grapheme_indices(true) {
            folded.push_str(&normalized(grapheme));
            source.resize(folded.len(), start..start + grapheme.len());
        }
        let mut ranges = Vec::new();
        for (at, hit) in folded.match_indices(&self.query) {
            let range = source[at].start..source[at + hit.len() - 1].end;
            if ranges
                .last()
                .is_none_or(|last: &std::ops::Range<usize>| last.end <= range.start)
            {
                ranges.push(range);
            }
        }
        ranges
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(title: &str, index: u128) -> Task {
        let at = chrono::TimeZone::with_ymd_and_hms(&chrono::Utc, 2026, 6, 1, 0, 0, 0).unwrap();
        Task {
            title_pinned: false,
            id: backend_protocol::TaskId::from_uuid(uuid::Uuid::from_u128(index)),
            slug: None,
            project_id: backend_protocol::ProjectId::from_uuid(uuid::Uuid::from_u128(1)),
            parent_task_id: None,
            title: title.into(),
            home_dir: None,
            icon: None,
            archived_at: None,
            description: None,
            status: backend_protocol::TaskStatus::Completed,
            due_at: None,
            branch: None,
            worktree_path: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            created_at: at,
            updated_at: at,
            sort_order: 0,
            last_executor: None,
            last_summary: None,
            forked_from_title: None,
            delegated_from_title: None,
            delegated_from_id: None,
            note: None,
            merge_state: None,
            archive_reason: None,
        }
    }

    #[test]
    fn sidebar_search_keeps_only_matching_branches_and_counts_real_hits() {
        let mut tasks = vec![
            task("Lead", 1),
            task("Middle", 2),
            task("署名 TestFlight", 3),
            task("Other", 4),
        ];
        tasks[1].delegated_from_id = Some(tasks[0].id);
        tasks[2].delegated_from_id = Some(tasks[1].id);
        tasks[3].delegated_from_id = Some(tasks[0].id);
        let mut matches = SidebarMatches::new("  ＦＬＩＧht  ");
        matches.narrow(&mut tasks, &HashSet::new(), |_| true);
        assert_eq!(tasks.len(), 3);
        assert_eq!(matches.children[&tasks[0].id], 2);
        assert_eq!(matches.hits, HashSet::from([tasks[2].id]));
        assert_eq!(
            &tasks[2].title[matches.ranges(&tasks[2].title)[0].clone()],
            "Flight"
        );
    }

    #[test]
    fn sidebar_search_combines_project_or_continuation_with_status() {
        let mut tasks = vec![task("Lead", 1), task("Worker", 2), task("Other", 3)];
        tasks[1].forked_from_title = Some("旧 UI".into());
        tasks[1].delegated_from_id = Some(tasks[0].id);
        tasks[0].delegated_from_id = Some(tasks[1].id);
        let mut continued = SidebarMatches::new("旧 u");
        continued.narrow(&mut tasks.clone(), &HashSet::new(), |_| true);
        assert_eq!(continued.hits, HashSet::from([tasks[1].id]));
        let mut project = SidebarMatches::new("ProJ");
        assert!(project.contains("My Project"));
        let projects = HashSet::from([tasks[0].project_id]);
        project.narrow(&mut tasks, &projects, |task| task.title == "Worker");
        assert_eq!(project.hits, HashSet::from([tasks[1].id]));
        assert_eq!(tasks.len(), 2);
    }

    #[test]
    fn sidebar_highlights_cover_whole_original_graphemes() {
        let text = "ＡﬃＡ ﬃ";
        let ranges = SidebarMatches::new("f").ranges(text);
        assert_eq!(
            ranges.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>(),
            ["ﬃ", "ﬃ"]
        );
        assert!(SidebarMatches::new("  ").ranges(text).is_empty());
    }

    fn facts(state: SessionState) -> FilterFacts {
        FilterFacts {
            state,
            unread: false,
            merge: None,
            environment: "computer".into(),
        }
    }

    #[test]
    fn show_defaults_to_a_one_line_row_and_ignores_unreadable_values() {
        let mut state = Map::new();
        assert_eq!(
            read_show(&state),
            ShowOptions {
                updated_time: true,
                pull_request: true,
                environment: true,
                branch: false,
                summary: false,
            }
        );
        state.insert(
            SHOW_STORAGE_KEY.into(),
            serde_json::json!({ "summary": true, "branch": "yes", "updated-time": false }),
        );
        let read = read_show(&state);
        assert!(read.summary);
        assert!(!read.branch);
        assert!(!read.updated_time);
        assert!(read.pull_request);
    }

    #[test]
    fn show_round_trips_through_its_stored_value() {
        let options = ShowOptions::default()
            .toggled(ShowOption::Summary)
            .toggled(ShowOption::UpdatedTime);
        let mut state = Map::new();
        state.insert(SHOW_STORAGE_KEY.into(), options.to_value());
        assert_eq!(read_show(&state), options);
    }

    #[test]
    fn status_order_puts_waiting_and_running_sessions_first_and_keeps_ties_in_place() {
        let session = |index: u128, title: &str, awaiting: bool, running: bool, status| {
            let mut session = task(title, index);
            session.awaiting_input = awaiting;
            session.active_session_id = running.then(|| uuid::Uuid::from_u128(100 + index));
            session.status = status;
            session
        };
        use backend_protocol::TaskStatus::{Completed, Failed, InProgress};
        let mut tasks = vec![
            session(1, "done-a", false, false, Completed),
            session(2, "running", false, true, InProgress),
            session(3, "done-b", false, false, Completed),
            session(4, "waiting", true, true, InProgress),
            session(5, "failed", false, false, Failed),
        ];
        let mut updated = tasks.clone();
        apply_chat_order(
            &mut updated,
            ChatOrder::Updated,
            crate::session_run_state::task_activity,
        );
        assert_eq!(updated, tasks);
        apply_chat_order(
            &mut tasks,
            ChatOrder::Status,
            crate::session_run_state::task_activity,
        );
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.title.as_str())
                .collect::<Vec<_>>(),
            ["waiting", "running", "failed", "done-a", "done-b"]
        );
    }

    #[test]
    fn empty_filters_keep_everything() {
        let filters = SidebarFilters::default();
        assert!(!filters.is_active());
        assert!(filters.matches(&facts(SessionState::Completed)));
    }

    #[test]
    fn values_in_one_dimension_widen_and_dimensions_narrow() {
        let mut filters = SidebarFilters::default();
        filters.toggle_status(StatusFilter::NeedsInput);
        filters.toggle_status(StatusFilter::Running);
        assert!(filters.matches(&facts(SessionState::Running)));
        assert!(filters.matches(&facts(SessionState::NeedsInput)));
        assert!(!filters.matches(&facts(SessionState::Completed)));

        filters.toggle_pull_request(PullRequestFilter::Open);
        let mut open = facts(SessionState::Running);
        open.merge = Some(SessionMergeState::Open);
        assert!(filters.matches(&open));
        assert!(!filters.matches(&facts(SessionState::Running)));
    }

    #[test]
    fn unread_matches_on_read_state_not_on_run_state() {
        let mut filters = SidebarFilters::default();
        filters.toggle_status(StatusFilter::Unread);
        let mut unread = facts(SessionState::Completed);
        unread.unread = true;
        assert!(filters.matches(&unread));
        assert!(!filters.matches(&facts(SessionState::Completed)));
    }

    #[test]
    fn unknown_merge_state_counts_as_no_pull_request() {
        let mut filters = SidebarFilters::default();
        filters.toggle_pull_request(PullRequestFilter::None);
        let mut unknown = facts(SessionState::Completed);
        unknown.merge = Some(SessionMergeState::Unknown);
        assert!(filters.matches(&unknown));
    }

    #[test]
    fn environment_matches_by_key() {
        let mut filters = SidebarFilters::default();
        filters.toggle_environment(environment_key(&LocationLabel::Host("spark".into())));
        let mut on_host = facts(SessionState::Running);
        on_host.environment = "host:spark".into();
        assert!(filters.matches(&on_host));
        assert!(!filters.matches(&facts(SessionState::Running)));
    }

    #[test]
    fn toggling_twice_clears_a_value() {
        let mut filters = SidebarFilters::default();
        filters.toggle_status(StatusFilter::Failed);
        filters.toggle_status(StatusFilter::Failed);
        assert!(!filters.is_active());
    }

    #[test]
    fn filters_round_trip_and_drop_unknown_values() {
        let mut filters = SidebarFilters::default();
        filters.toggle_status(StatusFilter::Unread);
        filters.toggle_pull_request(PullRequestFilter::Merged);
        filters.toggle_environment("cloud".into());
        let mut state = Map::new();
        state.insert(FILTERS_STORAGE_KEY.into(), filters.to_value());
        assert_eq!(read_filters(&state), filters);

        state.insert(
            FILTERS_STORAGE_KEY.into(),
            serde_json::json!({ "status": ["running", "someday"], "pull-request": [1] }),
        );
        let read = read_filters(&state);
        assert_eq!(read.status, BTreeSet::from([StatusFilter::Running]));
        assert!(read.pull_request.is_empty());
    }

    #[test]
    fn chat_order_defaults_to_updated() {
        let mut state = Map::new();
        assert_eq!(read_chat_order(&state), ChatOrder::Updated);
        state.insert(
            CHAT_ORDER_STORAGE_KEY.into(),
            Value::String("status".into()),
        );
        assert_eq!(read_chat_order(&state), ChatOrder::Status);
    }
}
