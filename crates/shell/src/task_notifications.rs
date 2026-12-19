//! Exact task-transition and desktop-notification behavior from the pinned
//! desktop client.  The tracker is deliberately pure: it advances its
//! baseline even while the app is focused, so a transition suppressed in the
//! foreground is never replayed after the window loses focus.

use std::collections::HashMap;

use ui_core::i18n::{Locale, TranslationKey as T};

use backend_protocol::{NotificationConfig, Project, Task, TaskId, TaskStatus};

/// A session to bring forward, and what to show in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionNotificationTarget {
    pub project_id: String,
    pub task_id: String,
    pub reveal: Option<SessionReveal>,
}

/// What the session opens on, past its conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionReveal {
    /// A file as a tab, read through the run's worktree, at a line.
    File {
        path: String,
        task_run_id: Option<backend_protocol::RunId>,
        line: Option<usize>,
    },
    /// The session's changes, in the Git panel.
    Changes,
}

impl SessionReveal {
    /// The reference the main window's file opener takes: `path:line`.
    pub fn file_reference(path: &str, line: Option<usize>) -> String {
        match line {
            Some(line) => format!("{path}:{line}"),
            None => path.to_owned(),
        }
    }
}

/// What a host route opens in a workspace window: a session (from a
/// notification click or the edge) or a named view. Hosts carry it as an
/// opaque string (`HostEvent::Route`, `Lifecycle::ShowInMainWindow`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellRoute {
    Session(SessionNotificationTarget),
    View(String),
}

const SESSION_ROUTE: &str = "/session";
const VIEW_ROUTE: &str = "/view/";

impl ShellRoute {
    pub fn to_route(&self) -> String {
        match self {
            Self::View(view) => format!("{VIEW_ROUTE}{view}"),
            Self::Session(target) => {
                let mut query = url::form_urlencoded::Serializer::new(String::new());
                query.append_pair("project", &target.project_id);
                query.append_pair("task", &target.task_id);
                match &target.reveal {
                    None => {}
                    Some(SessionReveal::Changes) => {
                        query.append_pair("reveal", "changes");
                    }
                    Some(SessionReveal::File {
                        path,
                        task_run_id,
                        line,
                    }) => {
                        query.append_pair("reveal", "file");
                        query.append_pair("path", path);
                        if let Some(run) = task_run_id {
                            query.append_pair("run", &run.to_string());
                        }
                        if let Some(line) = line {
                            query.append_pair("line", &line.to_string());
                        }
                    }
                }
                format!("{SESSION_ROUTE}?{}", query.finish())
            }
        }
    }

    /// The route `route` names, or `None` for any other string.
    pub fn parse(route: &str) -> Option<Self> {
        if let Some(view) = route.strip_prefix(VIEW_ROUTE) {
            return (!view.is_empty()).then(|| Self::View(view.to_owned()));
        }
        let query = route.strip_prefix(SESSION_ROUTE)?.strip_prefix('?')?;
        let pairs: std::collections::HashMap<String, String> =
            url::form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect();
        let reveal = match pairs.get("reveal").map(String::as_str) {
            None => None,
            Some("changes") => Some(SessionReveal::Changes),
            Some("file") => Some(SessionReveal::File {
                path: pairs.get("path")?.clone(),
                task_run_id: match pairs.get("run") {
                    Some(run) => Some(
                        run.parse::<uuid::Uuid>()
                            .ok()
                            .map(backend_protocol::RunId::from_uuid)?,
                    ),
                    None => None,
                },
                line: match pairs.get("line") {
                    Some(line) => Some(line.parse().ok()?),
                    None => None,
                },
            }),
            Some(_) => return None,
        };
        Some(Self::Session(SessionNotificationTarget {
            project_id: pairs.get("project")?.clone(),
            task_id: pairs.get("task")?.clone(),
            reveal,
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskNotificationKind {
    Completed,
    Failed,
    InputNeeded,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskNotification {
    pub kind: TaskNotificationKind,
    pub title: &'static str,
    pub body: String,
    pub target: SessionNotificationTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TaskSignal {
    status: TaskStatus,
    awaiting_input: bool,
    address: String,
}

#[derive(Default)]
pub struct TaskNotificationTracker {
    signal_by_id: HashMap<TaskId, TaskSignal>,
    baseline_captured: bool,
    ended: Vec<(String, crate::edge::model::AttentionKind)>,
}

impl TaskNotificationTracker {
    /// Observe one authoritative cross-project task snapshot.
    ///
    /// Completion notifications are returned before input-needed
    /// notifications, matching the original two-list concatenation.  The
    /// first enabled snapshot is always a silent baseline.
    pub fn observe(
        &mut self,
        tasks: &[Task],
        projects: &[Project],
        config: Option<&NotificationConfig>,
        window_active: bool,
    ) -> Vec<TaskNotification> {
        let current = tasks
            .iter()
            .map(|task| (task.id, task))
            .collect::<HashMap<_, _>>();
        for (id, before) in &self.signal_by_id {
            let now = current.get(id).copied();
            if before.awaiting_input && now.is_none_or(|task| !task.awaiting_input) {
                self.ended.push((
                    before.address.clone(),
                    crate::edge::model::AttentionKind::Question,
                ));
            }
            if is_finished(&before.status) && now.is_none_or(|task| task.status != before.status) {
                self.ended.push((
                    before.address.clone(),
                    if matches!(before.status, TaskStatus::Failed) {
                        crate::edge::model::AttentionKind::Failed
                    } else {
                        crate::edge::model::AttentionKind::Complete
                    },
                ));
            }
        }
        let Some(config) = config else {
            self.reset();
            return Vec::new();
        };
        let complete_enabled = config.enabled && config.on_task_complete;
        let input_enabled = config.enabled && config.on_input_needed;
        if !complete_enabled && !input_enabled {
            self.reset();
            return Vec::new();
        }

        let mut next_signals = HashMap::with_capacity(tasks.len());
        let mut completed_now = Vec::new();
        let mut input_needed_now = Vec::new();

        for task in tasks {
            let next = TaskSignal {
                status: task.status.clone(),
                awaiting_input: task.awaiting_input,
                address: task.slug.clone().unwrap_or_else(|| task.id.to_string()),
            };
            let before = self.signal_by_id.get(&task.id);
            next_signals.insert(task.id, next.clone());

            if self.baseline_captured {
                if let Some(before) = before {
                    let transitioned_to_finished = before.status != next.status
                        && is_finished(&next.status)
                        && !is_finished(&before.status);
                    if complete_enabled && transitioned_to_finished {
                        let (kind, title) = if matches!(next.status, TaskStatus::Failed) {
                            (
                                TaskNotificationKind::Failed,
                                Locale::En.original_text(T::NotificationTaskFailedTitle),
                            )
                        } else {
                            (
                                TaskNotificationKind::Completed,
                                Locale::En.original_text(T::NotificationTaskCompleteTitle),
                            )
                        };
                        completed_now.push(notification(task, projects, kind, title));
                    }

                    if input_enabled && !before.awaiting_input && next.awaiting_input {
                        input_needed_now.push(notification(
                            task,
                            projects,
                            TaskNotificationKind::InputNeeded,
                            Locale::En.original_text(T::NotificationInputNeededTitle),
                        ));
                    }
                }
            }
        }

        self.signal_by_id = next_signals;
        if !self.baseline_captured {
            self.baseline_captured = true;
            return Vec::new();
        }

        completed_now.extend(input_needed_now);
        if window_active {
            Vec::new()
        } else {
            completed_now
        }
    }

    pub fn reset(&mut self) {
        for before in self.signal_by_id.values() {
            for kind in [
                crate::edge::model::AttentionKind::Question,
                crate::edge::model::AttentionKind::Failed,
                crate::edge::model::AttentionKind::Complete,
            ] {
                self.ended.push((before.address.clone(), kind));
            }
        }
        self.signal_by_id.clear();
        self.baseline_captured = false;
    }

    pub fn take_ended(&mut self) -> Vec<(String, crate::edge::model::AttentionKind)> {
        std::mem::take(&mut self.ended)
    }
}

fn is_finished(status: &TaskStatus) -> bool {
    matches!(status, TaskStatus::Completed | TaskStatus::Failed)
}

fn notification(
    task: &Task,
    projects: &[Project],
    kind: TaskNotificationKind,
    title: &'static str,
) -> TaskNotification {
    let project_id = projects
        .iter()
        .find(|project| project.id == task.project_id)
        .and_then(|project| project.slug.clone())
        .unwrap_or_else(|| task.project_id.to_string());
    let task_id = task.slug.clone().unwrap_or_else(|| task.id.to_string());
    TaskNotification {
        kind,
        title,
        body: task.title.clone(),
        target: SessionNotificationTarget {
            project_id,
            task_id,
            reveal: None,
        },
    }
}

impl TaskNotification {
    pub fn with_locale(mut self, locale: Locale) -> Self {
        self.title = locale.original_text(match self.kind {
            TaskNotificationKind::Completed => T::NotificationTaskCompleteTitle,
            TaskNotificationKind::Failed => T::NotificationTaskFailedTitle,
            TaskNotificationKind::InputNeeded => T::NotificationInputNeededTitle,
        });
        self
    }
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use uuid::Uuid;

    use backend_protocol::{ProjectId, Task};

    use super::*;

    #[test]
    fn routes_round_trip_sessions_reveals_and_views() {
        let run = backend_protocol::RunId::from_uuid(Uuid::from_u128(9));
        for route in [
            ShellRoute::View("settings".into()),
            ShellRoute::Session(SessionNotificationTarget {
                project_id: "p".into(),
                task_id: "t".into(),
                reveal: None,
            }),
            ShellRoute::Session(SessionNotificationTarget {
                project_id: "p".into(),
                task_id: "t".into(),
                reveal: Some(SessionReveal::Changes),
            }),
            ShellRoute::Session(SessionNotificationTarget {
                project_id: "p".into(),
                task_id: "t".into(),
                reveal: Some(SessionReveal::File {
                    path: "src/a b.rs".into(),
                    task_run_id: Some(run),
                    line: Some(12),
                }),
            }),
        ] {
            assert_eq!(ShellRoute::parse(&route.to_route()), Some(route));
        }
        assert_eq!(ShellRoute::parse(ui_core::host::SESSION_ENDED_ROUTE), None);
        assert_eq!(ShellRoute::parse("/session?task=t"), None);
    }

    fn task(id: Uuid, project_id: ProjectId, status: TaskStatus, awaiting_input: bool) -> Task {
        Task {
            title_pinned: false,
            id: TaskId::from_uuid(id),
            slug: Some(format!("task-{}", &id.to_string()[..8])),
            project_id,
            parent_task_id: None,
            title: format!("Task {}", &id.to_string()[..8]),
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
            awaiting_input,
            created_at: Utc::now(),
            updated_at: Utc::now(),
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

    fn project(id: ProjectId) -> Project {
        Project {
            id,
            slug: Some("project-slug".into()),
            name: "Project".into(),
            git_repo_path: "/tmp/project".into(),
            setup_script: None,
            dev_script: None,
            cleanup_script: None,
            copy_files: None,
            badge_color: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            is_general: false,
            is_current_general: false,
        }
    }

    #[test]
    fn observation_is_linear_in_the_number_of_sessions() {
        // Every feed update is observed on the UI thread, and a live profile
        // holds thousands of sessions. A pairwise lookup over 100,000 takes
        // seconds; a linear pass takes milliseconds.
        let project_id = ProjectId::from_uuid(Uuid::from_u128(1));
        let tasks = (0..100_000u128)
            .map(|seed| {
                task(
                    Uuid::from_u128(seed + 2),
                    project_id,
                    TaskStatus::Completed,
                    false,
                )
            })
            .collect::<Vec<_>>();
        let projects = [project(project_id)];
        let config = NotificationConfig::default();
        let mut tracker = TaskNotificationTracker::default();
        let started = std::time::Instant::now();
        tracker.observe(&tasks, &projects, Some(&config), false);
        tracker.observe(&tasks, &projects, Some(&config), false);
        tracker.observe(&tasks[1..], &projects, Some(&config), false);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "observing 100,000 sessions took {:?}",
            started.elapsed()
        );
        assert_eq!(
            tracker.take_ended().len(),
            1,
            "only the removed session ended"
        );
    }

    #[test]
    fn first_enabled_snapshot_is_a_silent_baseline() {
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let tasks = vec![task(
            Uuid::new_v4(),
            project_id,
            TaskStatus::Completed,
            true,
        )];
        let mut tracker = TaskNotificationTracker::default();
        assert!(tracker
            .observe(
                &tasks,
                &[project(project_id)],
                Some(&NotificationConfig::default()),
                false,
            )
            .is_empty());
    }

    #[test]
    fn completion_precedes_input_needed_and_targets_prefer_slugs() {
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let task_id = Uuid::new_v4();
        let projects = [project(project_id)];
        let mut tracker = TaskNotificationTracker::default();
        let initial = task(task_id, project_id, TaskStatus::InProgress, false);
        tracker.observe(
            &[initial],
            &projects,
            Some(&NotificationConfig::default()),
            false,
        );

        let changed = task(task_id, project_id, TaskStatus::Failed, true);
        let notifications = tracker.observe(
            &[changed],
            &projects,
            Some(&NotificationConfig::default()),
            false,
        );
        assert_eq!(notifications.len(), 2);
        assert_eq!(notifications[0].kind, TaskNotificationKind::Failed);
        assert_eq!(notifications[0].title, "Task failed");
        assert_eq!(notifications[1].kind, TaskNotificationKind::InputNeeded);
        assert_eq!(notifications[1].title, "Waiting for your answer");
        assert_eq!(notifications[0].target.project_id, "project-slug");
        assert_eq!(
            notifications[0].target.task_id,
            format!("task-{}", &task_id.to_string()[..8])
        );
    }

    #[test]
    fn all_notification_transitions_resolve_the_dispatch_locale() {
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        for (status, input, expected) in [
            (
                TaskStatus::Completed,
                false,
                T::NotificationTaskCompleteTitle,
            ),
            (TaskStatus::Failed, false, T::NotificationTaskFailedTitle),
            (
                TaskStatus::InProgress,
                true,
                T::NotificationInputNeededTitle,
            ),
        ] {
            let id = Uuid::new_v4();
            let mut tracker = TaskNotificationTracker::default();
            tracker.observe(
                &[task(id, project_id, TaskStatus::InProgress, false)],
                &[],
                Some(&NotificationConfig::default()),
                false,
            );
            let result = tracker.observe(
                &[task(id, project_id, status, input)],
                &[],
                Some(&NotificationConfig::default()),
                false,
            );
            assert_eq!(result.len(), 1);
            for locale in [Locale::En, Locale::Ja] {
                assert_eq!(
                    result[0].clone().with_locale(locale).title,
                    locale.original_text(expected)
                );
            }
        }
    }

    #[test]
    fn foreground_transition_is_suppressed_without_replay() {
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let task_id = Uuid::new_v4();
        let projects = [project(project_id)];
        let mut tracker = TaskNotificationTracker::default();
        tracker.observe(
            &[task(task_id, project_id, TaskStatus::InProgress, false)],
            &projects,
            Some(&NotificationConfig::default()),
            true,
        );
        let completed = task(task_id, project_id, TaskStatus::Completed, false);
        assert!(tracker
            .observe(
                std::slice::from_ref(&completed),
                &projects,
                Some(&NotificationConfig::default()),
                true,
            )
            .is_empty());
        assert!(tracker
            .observe(
                &[completed],
                &projects,
                Some(&NotificationConfig::default()),
                false,
            )
            .is_empty());
    }

    #[test]
    fn disabling_resets_the_baseline_and_finished_states_do_not_replay() {
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let task_id = Uuid::new_v4();
        let projects = [project(project_id)];
        let mut tracker = TaskNotificationTracker::default();
        tracker.observe(
            &[task(task_id, project_id, TaskStatus::InProgress, false)],
            &projects,
            Some(&NotificationConfig::default()),
            false,
        );
        let disabled = NotificationConfig {
            enabled: false,
            ..NotificationConfig::default()
        };
        tracker.observe(&[], &projects, Some(&disabled), false);
        assert!(tracker
            .observe(
                &[task(task_id, project_id, TaskStatus::Completed, false)],
                &projects,
                Some(&NotificationConfig::default()),
                false,
            )
            .is_empty());
    }

    #[test]
    fn changing_between_finished_statuses_does_not_notify_twice() {
        let project_id = ProjectId::from_uuid(Uuid::new_v4());
        let task_id = Uuid::new_v4();
        let projects = [project(project_id)];
        let mut tracker = TaskNotificationTracker::default();
        tracker.observe(
            &[task(task_id, project_id, TaskStatus::Completed, false)],
            &projects,
            Some(&NotificationConfig::default()),
            false,
        );
        assert!(tracker
            .observe(
                &[task(task_id, project_id, TaskStatus::Failed, false)],
                &projects,
                Some(&NotificationConfig::default()),
                false,
            )
            .is_empty());
    }
}
