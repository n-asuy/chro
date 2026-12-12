//! Pure session grouping rules used by the left dock.
//!
//! Started as a port of the original `session-grouping.ts` domain module. The
//! left panel groups by project (its Pinned / Projects / Chats bands) unless
//! the customize menu picks another axis: status, last update, where the
//! session runs, or no grouping.

use std::collections::{HashMap, HashSet};

use backend_protocol::{ProjectId, Task, TaskId, TaskStatus};

use crate::remote_hosts::LocationLabel;
use crate::session_run_state::{SessionActivity, SessionOutcome};
use chrono::{Local, TimeZone};
use serde_json::{Map, Value};

/// The locale project names collate in: the host's locale, set once when
/// shared UI is initialized.
static COLLATION_LOCALE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Collate project names in `locale` (a BCP 47 tag). The first call wins;
/// the collator is built on first use.
pub fn set_collation_locale(locale: &str) {
    let _ = COLLATION_LOCALE.set(locale.to_owned());
}

/// Use the host locale's collation, including case and Japanese tailoring.
pub fn compare_project_names(left: &str, right: &str) -> std::cmp::Ordering {
    static COLLATOR: std::sync::OnceLock<icu_collator::CollatorBorrowed<'static>> =
        std::sync::OnceLock::new();
    COLLATOR
        .get_or_init(|| {
            let locale = COLLATION_LOCALE
                .get()
                .and_then(|locale| locale.parse::<icu_locale::Locale>().ok())
                .unwrap_or_else(|| "en".parse().expect("default collation locale"));
            icu_collator::Collator::try_new(locale.into(), Default::default())
                .expect("bundled locale collation")
        })
        .compare(left, right)
}

pub const STORAGE_KEY: &str = "workspace-layout:session-group-mode:v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionGroupMode {
    None,
    Project,
    Status,
    Date,
    Environment,
}

impl SessionGroupMode {
    /// In the order the customize menu lists them.
    pub const ALL: [Self; 5] = [
        Self::Project,
        Self::Status,
        Self::Date,
        Self::Environment,
        Self::None,
    ];

    pub const fn storage_value(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Project => "project",
            Self::Status => "status",
            Self::Date => "date",
            Self::Environment => "environment",
        }
    }

    pub fn from_storage_value(value: &str) -> Option<Self> {
        Some(match value {
            "none" => Self::None,
            "project" => Self::Project,
            "status" => Self::Status,
            "date" => Self::Date,
            "environment" => Self::Environment,
            _ => return None,
        })
    }
}

/// Grouped by project unless the user picked another axis.
pub fn read_group_mode(ui_state: &Map<String, Value>) -> SessionGroupMode {
    ui_state
        .get(STORAGE_KEY)
        .and_then(Value::as_str)
        .and_then(SessionGroupMode::from_storage_value)
        .unwrap_or(SessionGroupMode::Project)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionState {
    NeedsInput,
    Running,
    Pending,
    Completed,
    Failed,
    Cancelled,
}

const SESSION_STATE_ORDER: [SessionState; 6] = [
    SessionState::NeedsInput,
    SessionState::Running,
    SessionState::Pending,
    SessionState::Completed,
    SessionState::Failed,
    SessionState::Cancelled,
];

/// The status band a session's activity puts it in. A stopping session is
/// still running; one that has not finished a turn, or reports a status this
/// client does not know, is pending.
pub fn session_state_of(activity: SessionActivity) -> SessionState {
    match activity {
        SessionActivity::NeedsInput => SessionState::NeedsInput,
        SessionActivity::Running | SessionActivity::Stopping => SessionState::Running,
        SessionActivity::Idle(SessionOutcome::Completed) => SessionState::Completed,
        SessionActivity::Idle(SessionOutcome::Failed) => SessionState::Failed,
        SessionActivity::Idle(SessionOutcome::Archived) => SessionState::Cancelled,
        SessionActivity::Idle(SessionOutcome::New) => SessionState::Pending,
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

const DATE_BUCKET_ORDER: [DateBucket; 5] = [
    DateBucket::Today,
    DateBucket::Yesterday,
    DateBucket::Last7,
    DateBucket::Last30,
    DateBucket::Older,
];

const DAY_MILLIS: i64 = 86_400_000;

/// Bucket an RFC3339 timestamp by calendar distance from the local start of
/// today. Invalid timestamps intentionally fall into `Older`.
pub fn derive_date_bucket(updated_at: &str, now_millis: i64) -> DateBucket {
    let Some(updated_millis) = chrono::DateTime::parse_from_rfc3339(updated_at)
        .ok()
        .map(|date| date.timestamp_millis())
    else {
        return DateBucket::Older;
    };
    let Some(now) = Local.timestamp_millis_opt(now_millis).single() else {
        return DateBucket::Older;
    };
    let Some(midnight) = now.date_naive().and_hms_opt(0, 0, 0) else {
        return DateBucket::Older;
    };
    let Some(today) = Local
        .from_local_datetime(&midnight)
        .earliest()
        .map(|date| date.timestamp_millis())
    else {
        return DateBucket::Older;
    };

    if updated_millis >= today {
        DateBucket::Today
    } else if updated_millis >= today - DAY_MILLIS {
        DateBucket::Yesterday
    } else if updated_millis >= today - 7 * DAY_MILLIS {
        DateBucket::Last7
    } else if updated_millis >= today - 30 * DAY_MILLIS {
        DateBucket::Last30
    } else {
        DateBucket::Older
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupLabels {
    pub state: HashMap<SessionState, String>,
    pub date_bucket: HashMap<DateBucket, String>,
    pub unknown_project: String,
    /// This computer and the cloud; a host is named by its own name.
    pub computer: String,
    pub cloud: String,
}

impl GroupLabels {
    pub fn localized(locale: ui_core::i18n::Locale) -> Self {
        use ui_core::i18n::TranslationKey as T;
        Self {
            state: [
                (SessionState::NeedsInput, T::StateNeedsInput),
                (SessionState::Running, T::StateRunning),
                (SessionState::Pending, T::StatePending),
                (SessionState::Completed, T::StateCompleted),
                (SessionState::Failed, T::StateFailed),
                (SessionState::Cancelled, T::StateCancelled),
            ]
            .into_iter()
            .map(|(state, key)| (state, locale.original_text(key).to_string()))
            .collect(),
            date_bucket: [
                (DateBucket::Today, T::DateToday),
                (DateBucket::Yesterday, T::DateYesterday),
                (DateBucket::Last7, T::DateLast7),
                (DateBucket::Last30, T::DateLast30),
                (DateBucket::Older, T::DateOlder),
            ]
            .into_iter()
            .map(|(bucket, key)| (bucket, locale.original_text(key).to_string()))
            .collect(),
            unknown_project: locale.original_text(T::UnknownProject).to_string(),
            computer: locale.original_text(T::CloudLocationComputer).to_string(),
            cloud: locale.original_text(T::CloudLocationCloud).to_string(),
        }
    }
}

impl Default for GroupLabels {
    fn default() -> Self {
        Self {
            state: HashMap::from([
                (SessionState::NeedsInput, "Needs input".into()),
                (SessionState::Running, "Running".into()),
                (SessionState::Pending, "Pending".into()),
                (SessionState::Completed, "Completed".into()),
                (SessionState::Failed, "Failed".into()),
                (SessionState::Cancelled, "Cancelled".into()),
            ]),
            date_bucket: HashMap::from([
                (DateBucket::Today, "Today".into()),
                (DateBucket::Yesterday, "Yesterday".into()),
                (DateBucket::Last7, "Previous 7 days".into()),
                (DateBucket::Last30, "Previous 30 days".into()),
                (DateBucket::Older, "Older".into()),
            ]),
            unknown_project: "Unknown project".into(),
            computer: "This computer".into(),
            cloud: "Cloud".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SessionGroup {
    pub key: String,
    pub label: String,
    pub project_id: Option<ProjectId>,
    pub tasks: Vec<Task>,
}

pub struct GroupSessionsInput<'a> {
    /// Sessions are already sorted by the caller. Their order is retained
    /// within each group.
    pub tasks: &'a [Task],
    pub mode: SessionGroupMode,
    pub project_names: &'a HashMap<ProjectId, String>,
    /// Project sections that must render even when empty, in display order.
    pub pinned_projects: &'a [(ProjectId, String)],
    pub now_millis: i64,
    pub labels: &'a GroupLabels,
    /// Where each started session runs. A session missing here runs on this
    /// computer.
    pub environments: &'a HashMap<TaskId, LocationLabel>,
    /// What each session is doing (the shell's session projection).
    pub activity: &'a dyn Fn(&Task) -> SessionActivity,
}

fn state_label(labels: &GroupLabels, state: SessionState) -> String {
    labels
        .state
        .get(&state)
        .cloned()
        .unwrap_or_else(|| format!("{state:?}"))
}

fn date_label(labels: &GroupLabels, bucket: DateBucket) -> String {
    labels
        .date_bucket
        .get(&bucket)
        .cloned()
        .unwrap_or_else(|| format!("{bucket:?}"))
}

pub fn group_sessions(input: GroupSessionsInput<'_>) -> Vec<SessionGroup> {
    match input.mode {
        SessionGroupMode::None => vec![SessionGroup {
            key: "all".into(),
            label: String::new(),
            project_id: None,
            tasks: input.tasks.to_vec(),
        }],
        SessionGroupMode::Project => group_by_project(input),
        SessionGroupMode::Status => {
            let mut buckets = HashMap::<SessionState, Vec<Task>>::new();
            for task in input.tasks {
                buckets
                    .entry(session_state_of((input.activity)(task)))
                    .or_default()
                    .push(task.clone());
            }
            SESSION_STATE_ORDER
                .into_iter()
                .filter_map(|state| {
                    let tasks = buckets.remove(&state)?;
                    Some(SessionGroup {
                        key: format!("status:{}", session_state_key(state)),
                        label: state_label(input.labels, state),
                        project_id: None,
                        tasks,
                    })
                })
                .collect()
        }
        SessionGroupMode::Environment => group_by_environment(input),
        SessionGroupMode::Date => {
            let mut buckets = HashMap::<DateBucket, Vec<Task>>::new();
            for task in input.tasks {
                let bucket = derive_date_bucket(&task.updated_at.to_rfc3339(), input.now_millis);
                buckets.entry(bucket).or_default().push(task.clone());
            }
            DATE_BUCKET_ORDER
                .into_iter()
                .filter_map(|bucket| {
                    let tasks = buckets.remove(&bucket)?;
                    Some(SessionGroup {
                        key: format!("date:{}", date_bucket_key(bucket)),
                        label: date_label(input.labels, bucket),
                        project_id: None,
                        tasks,
                    })
                })
                .collect()
        }
    }
}

/// This computer first, then the cloud, then each host by name.
fn group_by_environment(input: GroupSessionsInput<'_>) -> Vec<SessionGroup> {
    let mut by_environment = Vec::<(LocationLabel, Vec<Task>)>::new();
    for task in input.tasks {
        let location = input
            .environments
            .get(&task.id)
            .cloned()
            .unwrap_or(LocationLabel::Computer);
        match by_environment
            .iter_mut()
            .find(|(seen, _)| *seen == location)
        {
            Some((_, tasks)) => tasks.push(task.clone()),
            None => by_environment.push((location, vec![task.clone()])),
        }
    }
    let rank = |location: &LocationLabel| match location {
        LocationLabel::Computer => 0,
        LocationLabel::Cloud => 1,
        LocationLabel::Host(_) => 2,
    };
    by_environment.sort_by(|(left, _), (right, _)| {
        rank(left)
            .cmp(&rank(right))
            .then_with(|| match (left, right) {
                (LocationLabel::Host(left), LocationLabel::Host(right)) => {
                    compare_project_names(left, right)
                }
                _ => std::cmp::Ordering::Equal,
            })
    });
    by_environment
        .into_iter()
        .map(|(location, tasks)| SessionGroup {
            key: format!(
                "environment:{}",
                crate::sidebar_view::environment_key(&location)
            ),
            label: match &location {
                LocationLabel::Computer => input.labels.computer.clone(),
                LocationLabel::Cloud => input.labels.cloud.clone(),
                LocationLabel::Host(name) => name.clone(),
            },
            project_id: None,
            tasks,
        })
        .collect()
}

fn group_by_project(input: GroupSessionsInput<'_>) -> Vec<SessionGroup> {
    let mut by_project = indexmap::IndexMap::<ProjectId, Vec<Task>>::new();
    for task in input.tasks {
        by_project
            .entry(task.project_id)
            .or_default()
            .push(task.clone());
    }

    let mut groups = Vec::new();
    let mut seen = HashSet::new();
    for (id, name) in input.pinned_projects {
        seen.insert(*id);
        groups.push(SessionGroup {
            key: format!("project:{id}"),
            label: name.clone(),
            project_id: Some(*id),
            tasks: by_project.shift_remove(id).unwrap_or_default(),
        });
    }

    let mut extra = by_project.into_iter().collect::<Vec<_>>();
    extra.sort_by(|(left, _), (right, _)| {
        compare_project_names(
            input
                .project_names
                .get(left)
                .unwrap_or(&input.labels.unknown_project),
            input
                .project_names
                .get(right)
                .unwrap_or(&input.labels.unknown_project),
        )
    });
    for (id, tasks) in extra {
        if seen.contains(&id) {
            continue;
        }
        groups.push(SessionGroup {
            key: format!("project:{id}"),
            label: input
                .project_names
                .get(&id)
                .cloned()
                .unwrap_or_else(|| input.labels.unknown_project.clone()),
            project_id: Some(id),
            tasks,
        });
    }
    groups
}

/// Rows a long section shows before folding the rest behind "Show N more".
/// Folding only pays off when it hides at least two rows: the control is as
/// tall as a row, so hiding exactly one would save nothing.
pub const SESSION_PREVIEW_LIMIT: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct SessionPreview {
    /// Rows to render, in the caller's order.
    pub visible: Vec<Task>,
    /// Rows folded away; 0 means the section is shown in full.
    pub hidden_count: usize,
}

/// Fold a section down to its first rows. The focused session and sessions
/// waiting on the user stay visible wherever they sit, at their original
/// position, so folding never hides where the user is or what blocks on them.
pub fn preview_sessions(
    tasks: &[Task],
    is_active: impl Fn(&Task) -> bool,
    activity: impl Fn(&Task) -> SessionActivity,
) -> SessionPreview {
    let visible = tasks
        .iter()
        .enumerate()
        .filter(|(index, task)| {
            *index < SESSION_PREVIEW_LIMIT || is_active(task) || activity(task).needs_input()
        })
        .map(|(_, task)| task.clone())
        .collect::<Vec<_>>();
    let hidden_count = tasks.len() - visible.len();
    if hidden_count < 2 {
        return SessionPreview {
            visible: tasks.to_vec(),
            hidden_count: 0,
        };
    }
    SessionPreview {
        visible,
        hidden_count,
    }
}

/// Archive state of each streamed task as last observed.
pub type ArchiveObservation = HashMap<TaskId, bool>;

/// Diff the stream against the previous observation and return the tasks that
/// went from live to archived. A task first seen already archived is not a
/// transition: it was opened on purpose, e.g. from a directory's history, and
/// closing its tab would bounce focus back to whatever was open before.
pub fn observe_archive_transitions(
    previous: &ArchiveObservation,
    tasks: &[Task],
) -> (ArchiveObservation, HashSet<TaskId>) {
    let mut observed = ArchiveObservation::with_capacity(tasks.len());
    let mut newly_archived = HashSet::new();
    for task in tasks {
        let archived = matches!(task.status, TaskStatus::Cancelled);
        observed.insert(task.id, archived);
        if archived && previous.get(&task.id) == Some(&false) {
            newly_archived.insert(task.id);
        }
    }
    (observed, newly_archived)
}

/// The tabs that show one of `sessions`, in layout order.
pub fn tabs_showing<'a>(
    tabs: impl IntoIterator<Item = &'a workspace::Tab>,
    sessions: &HashSet<TaskId>,
) -> Vec<workspace::TabId> {
    tabs.into_iter()
        .filter(|tab| {
            matches!(tab.kind, workspace::TabKind::Session { task_id: Some(id), .. } if sessions.contains(&id))
        })
        .map(|tab| tab.id)
        .collect()
}

/// The sessions the tabs show, once each, in layout order.
pub fn session_tab_ids<'a>(tabs: impl IntoIterator<Item = &'a workspace::Tab>) -> Vec<TaskId> {
    let mut ids = Vec::new();
    for tab in tabs {
        if let workspace::TabKind::Session {
            task_id: Some(id), ..
        } = tab.kind
        {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// Tabs name sessions by id and are saved with the window's layout, while
/// sessions live on the server, so a session can go while the window is
/// closed or not watching. The window reconciles rather than watching for
/// deletions: once its session list is current, every session a tab shows
/// must be in it, or archived on the server, or the tab is closed.
#[derive(Debug, Default)]
pub struct SessionTabCheck {
    /// The task stream snapshot the archived answers belong to; a new one
    /// (startup, reconnect) asks again.
    epoch: u64,
    /// Confirmed archived, or not answerable now: their tabs stay.
    kept: HashSet<TaskId>,
    /// Asked about, not answered yet.
    asking: HashSet<TaskId>,
}

impl SessionTabCheck {
    /// Take the server's answers and the current state. Returns the sessions
    /// to ask about and the sessions whose tabs to close. `known` holds for
    /// a session this window has a row for (live, or its own pending one).
    pub fn reconcile(
        &mut self,
        epoch: u64,
        answers: Vec<crate::services::SessionCheck>,
        shown: &[TaskId],
        known: impl Fn(TaskId) -> bool,
    ) -> (Vec<TaskId>, Vec<TaskId>) {
        if epoch == 0 {
            // No complete session list yet: an empty one proves nothing.
            return (Vec::new(), Vec::new());
        }
        if epoch != self.epoch {
            self.epoch = epoch;
            self.kept.clear();
        }
        let mut gone = Vec::new();
        for answer in answers {
            for id in &answer.asked {
                self.asking.remove(id);
            }
            match answer.archived {
                Ok(archived) => {
                    gone.extend(
                        answer
                            .asked
                            .iter()
                            .filter(|id| !archived.contains(id) && !known(**id))
                            .copied(),
                    );
                    self.kept.extend(archived);
                }
                // Not answerable now: keep the tabs until the next snapshot.
                Err(_) => self.kept.extend(answer.asked),
            }
        }
        let ask = shown
            .iter()
            .filter(|id| {
                !known(**id)
                    && !self.kept.contains(id)
                    && !self.asking.contains(id)
                    && !gone.contains(id)
            })
            .copied()
            .collect::<Vec<_>>();
        self.asking.extend(ask.iter().copied());
        (ask, gone)
    }
}

pub fn is_inbox_session(
    task: &Task,
    open_project_ids: &HashSet<ProjectId>,
    scratch_project_ids: &HashSet<ProjectId>,
) -> bool {
    open_project_ids.contains(&task.project_id) || scratch_project_ids.contains(&task.project_id)
}

const fn session_state_key(state: SessionState) -> &'static str {
    match state {
        SessionState::NeedsInput => "needs_input",
        SessionState::Running => "running",
        SessionState::Pending => "pending",
        SessionState::Completed => "completed",
        SessionState::Failed => "failed",
        SessionState::Cancelled => "cancelled",
    }
}

const fn date_bucket_key(bucket: DateBucket) -> &'static str {
    match bucket {
        DateBucket::Today => "today",
        DateBucket::Yesterday => "yesterday",
        DateBucket::Last7 => "last7",
        DateBucket::Last30 => "last30",
        DateBucket::Older => "older",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ses_92_group_labels_follow_the_selected_catalog() {
        use ui_core::i18n::{Locale, TranslationKey as T};
        for locale in [Locale::En, Locale::Ja] {
            let labels = GroupLabels::localized(locale);
            assert_eq!(
                labels.state[&SessionState::NeedsInput],
                locale.original_text(T::StateNeedsInput)
            );
            assert_eq!(
                labels.date_bucket[&DateBucket::Today],
                locale.original_text(T::DateToday)
            );
            assert_eq!(
                labels.unknown_project,
                locale.original_text(T::UnknownProject)
            );
        }
        assert_ne!(
            GroupLabels::localized(Locale::En).unknown_project,
            GroupLabels::localized(Locale::Ja).unknown_project
        );
    }

    use chrono::{DateTime, Utc};
    use uuid::Uuid;

    use crate::session_run_state::task_activity;

    fn id(seed: u128) -> Uuid {
        Uuid::from_u128(seed)
    }

    fn task(seed: u128, project_seed: u128, status: TaskStatus, updated_at: &str) -> Task {
        Task {
            title_pinned: false,
            id: TaskId::from_uuid(id(seed)),
            slug: None,
            project_id: ProjectId::from_uuid(id(project_seed)),
            parent_task_id: None,
            title: format!("task-{seed}"),
            description: None,
            status,
            due_at: None,
            branch: None,
            worktree_path: None,
            home_dir: None,
            icon: None,
            archived_at: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            created_at: DateTime::parse_from_rfc3339("2026-06-01T00:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            updated_at: DateTime::parse_from_rfc3339(updated_at)
                .unwrap()
                .with_timezone(&Utc),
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
    fn equal_project_names_keep_the_first_session_encounter_order() {
        let tasks = [
            task(1, 2, TaskStatus::Pending, "2026-06-01T00:00:00Z"),
            task(2, 1, TaskStatus::Pending, "2026-06-01T00:00:00Z"),
        ];
        let names = tasks
            .iter()
            .map(|task| (task.project_id, "Same name".into()))
            .collect();
        let labels = GroupLabels::default();
        let groups = group_sessions(GroupSessionsInput {
            tasks: &tasks,
            mode: SessionGroupMode::Project,
            project_names: &names,
            pinned_projects: &[],
            now_millis: 0,
            labels: &labels,
            environments: &HashMap::new(),
            activity: &task_activity,
        });
        assert_eq!(
            groups
                .iter()
                .map(|group| group.project_id.unwrap())
                .collect::<Vec<_>>(),
            tasks.iter().map(|task| task.project_id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn project_name_order_uses_collation_instead_of_utf8_bytes() {
        use std::cmp::Ordering;
        assert_eq!(compare_project_names("alpha", "Beta"), Ordering::Less);
        assert_eq!(compare_project_names("éclair", "zebra"), Ordering::Less);
        let japanese = icu_collator::Collator::try_new(
            "ja".parse::<icu_locale::Locale>().unwrap().into(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(japanese.compare("ア", "い"), Ordering::Less);
    }

    #[test]
    fn group_mode_follows_the_stored_choice_and_defaults_to_project() {
        let mut state = Map::new();
        assert_eq!(read_group_mode(&state), SessionGroupMode::Project);
        for mode in SessionGroupMode::ALL {
            state.insert(
                STORAGE_KEY.into(),
                Value::String(mode.storage_value().into()),
            );
            assert_eq!(read_group_mode(&state), mode);
        }
        state.insert(STORAGE_KEY.into(), Value::String("inbox".into()));
        assert_eq!(read_group_mode(&state), SessionGroupMode::Project);
    }

    #[test]
    fn environment_groups_put_this_computer_first_then_cloud_then_hosts_by_name() {
        let tasks = vec![
            task(1, 101, TaskStatus::Pending, "2026-06-27T09:00:00Z"),
            task(2, 101, TaskStatus::Pending, "2026-06-27T08:00:00Z"),
            task(3, 101, TaskStatus::Pending, "2026-06-27T07:00:00Z"),
            task(4, 101, TaskStatus::Pending, "2026-06-27T06:00:00Z"),
            task(5, 101, TaskStatus::Pending, "2026-06-27T05:00:00Z"),
        ];
        let environments = HashMap::from([
            (tasks[0].id, LocationLabel::Host("zeta".into())),
            (tasks[1].id, LocationLabel::Cloud),
            (tasks[2].id, LocationLabel::Host("alpha".into())),
            (tasks[4].id, LocationLabel::Host("zeta".into())),
        ]);
        let labels = GroupLabels::default();
        let groups = group_sessions(GroupSessionsInput {
            tasks: &tasks,
            mode: SessionGroupMode::Environment,
            project_names: &HashMap::new(),
            pinned_projects: &[],
            now_millis: 0,
            labels: &labels,
            environments: &environments,
            activity: &task_activity,
        });
        assert_eq!(
            groups
                .iter()
                .map(|group| (group.key.as_str(), group.label.as_str(), group.tasks.len()))
                .collect::<Vec<_>>(),
            [
                ("environment:computer", "This computer", 1),
                ("environment:cloud", "Cloud", 1),
                ("environment:host:alpha", "alpha", 1),
                ("environment:host:zeta", "zeta", 2),
            ]
        );
        assert_eq!(groups[3].tasks[0].id, tasks[0].id);
        assert_eq!(groups[3].tasks[1].id, tasks[4].id);
    }

    #[test]
    fn group_mode_round_trips_only_original_values() {
        for mode in SessionGroupMode::ALL {
            assert_eq!(
                SessionGroupMode::from_storage_value(mode.storage_value()),
                Some(mode)
            );
        }
        assert_eq!(SessionGroupMode::from_storage_value("inbox"), None);
    }

    #[test]
    fn each_activity_has_one_status_band() {
        for (activity, state) in [
            (SessionActivity::NeedsInput, SessionState::NeedsInput),
            (SessionActivity::Running, SessionState::Running),
            (SessionActivity::Stopping, SessionState::Running),
            (
                SessionActivity::Idle(SessionOutcome::Completed),
                SessionState::Completed,
            ),
            (
                SessionActivity::Idle(SessionOutcome::Failed),
                SessionState::Failed,
            ),
            (
                SessionActivity::Idle(SessionOutcome::Archived),
                SessionState::Cancelled,
            ),
            (
                SessionActivity::Idle(SessionOutcome::New),
                SessionState::Pending,
            ),
        ] {
            assert_eq!(session_state_of(activity), state, "{activity:?}");
        }
    }

    #[test]
    fn date_buckets_use_local_calendar_distance_and_invalid_is_older() {
        let now = Local
            .with_ymd_and_hms(2026, 6, 27, 10, 0, 0)
            .single()
            .unwrap();
        let local_iso = |day: u32, hour: u32| {
            Local
                .with_ymd_and_hms(2026, 6, day, hour, 0, 0)
                .single()
                .unwrap()
                .to_rfc3339()
        };
        assert_eq!(
            derive_date_bucket(&local_iso(27, 0), now.timestamp_millis()),
            DateBucket::Today
        );
        assert_eq!(
            derive_date_bucket(&local_iso(26, 23), now.timestamp_millis()),
            DateBucket::Yesterday
        );
        assert_eq!(
            derive_date_bucket(&local_iso(23, 12), now.timestamp_millis()),
            DateBucket::Last7
        );
        assert_eq!(
            derive_date_bucket(&local_iso(10, 12), now.timestamp_millis()),
            DateBucket::Last30
        );
        assert_eq!(
            derive_date_bucket("not-a-date", now.timestamp_millis()),
            DateBucket::Older
        );
    }

    #[test]
    fn none_preserves_order_and_project_keeps_empty_pinned_sections() {
        let p1 = ProjectId::from_uuid(id(101));
        let p2 = ProjectId::from_uuid(id(102));
        let tasks = vec![
            task(1, 102, TaskStatus::Pending, "2026-06-27T09:00:00Z"),
            task(2, 102, TaskStatus::Pending, "2026-06-27T08:00:00Z"),
        ];
        let names = HashMap::from([(p1, "Alpha".into()), (p2, "Beta".into())]);
        let labels = GroupLabels::default();
        let none = group_sessions(GroupSessionsInput {
            tasks: &tasks,
            mode: SessionGroupMode::None,
            project_names: &names,
            pinned_projects: &[],
            now_millis: 0,
            labels: &labels,
            environments: &HashMap::new(),
            activity: &task_activity,
        });
        assert_eq!(none[0].key, "all");
        assert_eq!(
            none[0].tasks.iter().map(|task| task.id).collect::<Vec<_>>(),
            [tasks[0].id, tasks[1].id]
        );

        let projects = group_sessions(GroupSessionsInput {
            tasks: &tasks,
            mode: SessionGroupMode::Project,
            project_names: &names,
            pinned_projects: &[(p1, "Alpha".into()), (p2, "Beta".into())],
            now_millis: 0,
            labels: &labels,
            environments: &HashMap::new(),
            activity: &task_activity,
        });
        assert_eq!(
            projects
                .iter()
                .map(|group| group.project_id)
                .collect::<Vec<_>>(),
            [Some(p1), Some(p2)]
        );
        assert!(projects[0].tasks.is_empty());
        assert_eq!(projects[1].tasks.len(), 2);
    }

    #[test]
    fn status_and_date_groups_have_original_priority_order_and_skip_empty() {
        let mut waiting = task(1, 101, TaskStatus::Pending, "2026-06-27T09:00:00Z");
        waiting.awaiting_input = true;
        let mut running = task(2, 101, TaskStatus::Pending, "2026-06-27T08:00:00Z");
        running.active_session_id = Some(id(902));
        let complete = task(3, 101, TaskStatus::Completed, "2026-01-01T00:00:00Z");
        let tasks = vec![complete, waiting, running];
        let labels = GroupLabels::default();
        let names = HashMap::new();
        let now = DateTime::parse_from_rfc3339("2026-06-27T10:00:00Z")
            .unwrap()
            .timestamp_millis();
        let status = group_sessions(GroupSessionsInput {
            tasks: &tasks,
            mode: SessionGroupMode::Status,
            project_names: &names,
            pinned_projects: &[],
            now_millis: now,
            labels: &labels,
            environments: &HashMap::new(),
            activity: &task_activity,
        });
        assert_eq!(
            status
                .iter()
                .map(|group| group.key.as_str())
                .collect::<Vec<_>>(),
            ["status:needs_input", "status:running", "status:completed"]
        );

        let date = group_sessions(GroupSessionsInput {
            tasks: &tasks,
            mode: SessionGroupMode::Date,
            project_names: &names,
            pinned_projects: &[],
            now_millis: now,
            labels: &labels,
            environments: &HashMap::new(),
            activity: &task_activity,
        });
        assert_eq!(date.first().unwrap().key, "date:today");
        assert_eq!(date.last().unwrap().key, "date:older");
    }

    #[test]
    fn inbox_membership_keeps_open_or_scratch_and_drops_removed_projects() {
        let open = ProjectId::from_uuid(id(101));
        let scratch = ProjectId::from_uuid(id(102));
        let removed = ProjectId::from_uuid(id(103));
        let open_ids = HashSet::from([open]);
        let scratch_ids = HashSet::from([scratch]);
        assert!(is_inbox_session(
            &task(1, 101, TaskStatus::Pending, "2026-06-01T00:00:00Z"),
            &open_ids,
            &scratch_ids
        ));
        assert!(is_inbox_session(
            &task(2, 102, TaskStatus::Pending, "2026-06-01T00:00:00Z"),
            &open_ids,
            &scratch_ids
        ));
        assert!(!is_inbox_session(
            &task(3, 103, TaskStatus::Pending, "2026-06-01T00:00:00Z"),
            &open_ids,
            &scratch_ids
        ));
        assert!(!open_ids.contains(&removed));
    }

    fn many(count: u128) -> Vec<Task> {
        (0..count)
            .map(|seed| task(seed, 100, TaskStatus::Completed, "2026-06-01T00:00:00Z"))
            .collect()
    }

    fn seeds(tasks: &[Task]) -> Vec<u128> {
        tasks
            .iter()
            .map(|task| task.id.into_uuid().as_u128())
            .collect()
    }

    fn none_active(_: &Task) -> bool {
        false
    }

    #[test]
    fn preview_shows_everything_when_the_list_fits() {
        let tasks = many(5);
        let preview = preview_sessions(&tasks, none_active, task_activity);
        assert_eq!(seeds(&preview.visible), seeds(&tasks));
        assert_eq!(preview.hidden_count, 0);
    }

    #[test]
    fn preview_never_folds_a_single_row_behind_a_control_as_tall_as_the_row() {
        let preview = preview_sessions(&many(6), none_active, task_activity);
        assert_eq!(preview.visible.len(), 6);
        assert_eq!(preview.hidden_count, 0);
    }

    #[test]
    fn preview_keeps_the_first_five_rows_and_counts_the_rest_as_hidden() {
        let preview = preview_sessions(&many(9), none_active, task_activity);
        assert_eq!(seeds(&preview.visible), [0, 1, 2, 3, 4]);
        assert_eq!(preview.hidden_count, 4);
    }

    #[test]
    fn preview_keeps_the_active_session_visible_in_its_original_position() {
        let active = TaskId::from_uuid(id(7));
        let preview = preview_sessions(&many(9), |task| task.id == active, task_activity);
        assert_eq!(seeds(&preview.visible), [0, 1, 2, 3, 4, 7]);
        assert_eq!(preview.hidden_count, 3);
    }

    #[test]
    fn preview_keeps_sessions_waiting_on_the_user_visible() {
        let mut tasks = many(9);
        tasks[8].awaiting_input = true;
        let preview = preview_sessions(&tasks, none_active, task_activity);
        assert_eq!(seeds(&preview.visible), [0, 1, 2, 3, 4, 8]);
        assert_eq!(preview.hidden_count, 3);
    }

    #[test]
    fn preview_shows_everything_when_lifting_kept_rows_leaves_only_one_hidden() {
        let active = TaskId::from_uuid(id(6));
        let preview = preview_sessions(&many(7), |task| task.id == active, task_activity);
        assert_eq!(preview.visible.len(), 7);
        assert_eq!(preview.hidden_count, 0);
    }

    fn archivable(seed: u128, status: TaskStatus) -> Task {
        task(seed, 100, status, "2026-10-31T00:00:00Z")
    }

    #[test]
    fn archive_observation_reports_a_task_that_becomes_archived() {
        let (first, _) =
            observe_archive_transitions(&HashMap::new(), &[archivable(1, TaskStatus::Completed)]);
        let (_, archived) =
            observe_archive_transitions(&first, &[archivable(1, TaskStatus::Cancelled)]);
        assert_eq!(archived, HashSet::from([TaskId::from_uuid(id(1))]));
    }

    #[test]
    fn archive_observation_ignores_a_task_already_archived_when_first_seen() {
        let tasks = [archivable(1, TaskStatus::Cancelled)];
        let (first, archived) = observe_archive_transitions(&HashMap::new(), &tasks);
        assert!(archived.is_empty());
        let (_, archived) = observe_archive_transitions(&first, &tasks);
        assert!(archived.is_empty());
    }

    #[test]
    fn archive_observation_forgets_tasks_that_left_the_stream() {
        let (first, _) =
            observe_archive_transitions(&HashMap::new(), &[archivable(1, TaskStatus::Completed)]);
        let (gone, _) = observe_archive_transitions(&first, &[]);
        assert!(gone.is_empty());
        let (_, archived) =
            observe_archive_transitions(&gone, &[archivable(1, TaskStatus::Cancelled)]);
        assert!(archived.is_empty());
    }

    #[test]
    fn no_session_list_yet_proves_nothing_and_a_new_one_asks_again() {
        let shown = [TaskId::from_uuid(id(1))];
        let mut check = SessionTabCheck::default();
        assert_eq!(
            check.reconcile(0, Vec::new(), &shown, |_| false),
            (Vec::new(), Vec::new()),
            "before the first snapshot every tab looks unknown"
        );
        let (ask, _) = check.reconcile(1, Vec::new(), &shown, |_| false);
        assert_eq!(ask, shown);
        let answer = crate::services::SessionCheck {
            asked: shown.to_vec(),
            archived: Ok(HashSet::from(shown)),
        };
        assert_eq!(
            check.reconcile(1, vec![answer], &shown, |_| false),
            (Vec::new(), Vec::new()),
            "archived stays, and is not asked again"
        );
        let (ask, _) = check.reconcile(2, Vec::new(), &shown, |_| false);
        assert_eq!(ask, shown, "a reconnect may have missed its deletion");
    }

    #[test]
    fn a_session_that_came_back_live_is_not_closed() {
        let shown = [TaskId::from_uuid(id(1))];
        let mut check = SessionTabCheck::default();
        check.reconcile(1, Vec::new(), &shown, |_| false);
        let answer = crate::services::SessionCheck {
            asked: shown.to_vec(),
            archived: Ok(HashSet::new()),
        };
        let (_, gone) = check.reconcile(1, vec![answer], &shown, |_| true);
        assert!(gone.is_empty());
    }
}
