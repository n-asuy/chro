//! Projection from backend projects + tasks into the shell's left-dock model.
//!
//! Pure and time-parameterized so the grouping and the relative-time labels
//! are testable without a clock. The GUI layer renders these owned structs
//! directly; it holds no backend types.

use chrono::{DateTime, Utc};

use crate::types::{Project, Task, TaskStatus};

/// One project group in the session list.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct NavProject {
    pub id: server_contract::ProjectId,
    pub name: String,
    pub git_repo_path: String,
    pub is_general: bool,
    pub tasks: Vec<NavTask>,
}

/// One task row under a project.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct NavTask {
    /// Identifies the task so selecting a row can open its conversation.
    pub id: server_contract::TaskId,
    pub title: String,
    pub status: TaskStatus,
    pub awaiting_input: bool,
    /// Exact backend revision used to invalidate cached conversation previews.
    pub updated_at: DateTime<Utc>,
    /// Short relative-time label, e.g. `6h`, `1d`, `now`.
    pub relative: String,
}

/// Group tasks under their projects, newest task first, dropping projects with
/// no tasks. Projects appear in the order of their most recently updated task,
/// so active work floats to the top. A task whose project is unknown is grouped
/// under a neutral placeholder rather than dropped.
pub fn build_nav(projects: &[Project], tasks: &[Task], now: DateTime<Utc>) -> Vec<NavProject> {
    // Preserve first-seen order of projects while collecting their tasks.
    let mut order: Vec<server_contract::ProjectId> = Vec::new();
    let mut grouped: std::collections::HashMap<server_contract::ProjectId, Vec<&Task>> =
        std::collections::HashMap::new();
    for task in tasks {
        grouped.entry(task.project_id).or_default().push(task);
        if !order.contains(&task.project_id) {
            order.push(task.project_id);
        }
    }

    let mut result: Vec<(DateTime<Utc>, NavProject)> = Vec::new();
    for project_id in order {
        let project = projects.iter().find(|project| project.id == project_id);
        let name = project
            .map(|project| project.name.clone())
            .unwrap_or_else(|| "(unknown project)".to_string());
        let is_general = project.is_some_and(|project| project.is_general);
        let git_repo_path = project
            .map(|project| project.git_repo_path.clone())
            .unwrap_or_default();
        let mut rows = grouped.remove(&project_id).unwrap_or_default();
        rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        let newest = rows.first().map(|t| t.updated_at).unwrap_or(now);
        let tasks = rows
            .into_iter()
            .map(|task| NavTask {
                id: task.id,
                title: task.title.clone(),
                status: task.status.clone(),
                awaiting_input: task.awaiting_input,
                updated_at: task.updated_at,
                relative: relative_time(task.updated_at, now),
            })
            .collect();
        result.push((
            newest,
            NavProject {
                id: project_id,
                name,
                git_repo_path,
                is_general,
                tasks,
            },
        ));
    }

    // Most recently active project group first.
    result.sort_by_key(|row| std::cmp::Reverse(row.0));
    result.into_iter().map(|(_, project)| project).collect()
}

/// Compact relative-time label matching the reference session list
/// (`now`, `5m`, `3h`, `2d`, `1w`, `4mo`, `1y`). Future timestamps clamp to
/// `now`. Weeks stop at a month and months at a year, so an old session reads
/// as `4mo` rather than an unbounded week count.
pub fn relative_time(then: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - then).num_seconds().max(0);
    let minutes = secs / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    if minutes < 1 {
        "now".to_string()
    } else if minutes < 60 {
        format!("{minutes}m")
    } else if hours < 24 {
        format!("{hours}h")
    } else if days < 7 {
        format!("{days}d")
    } else if days < 30 {
        format!("{}w", days / 7)
    } else if days < 365 {
        format!("{}mo", days / 30)
    } else {
        format!("{}y", days / 365)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn project(id: &str, name: &str) -> Project {
        Project {
            id: id.parse().unwrap(),
            slug: None,
            name: name.into(),
            git_repo_path: String::new(),
            setup_script: None,
            dev_script: None,
            cleanup_script: None,
            copy_files: None,
            badge_color: None,
            created_at: Utc.timestamp_opt(0, 0).unwrap(),
            updated_at: Utc.timestamp_opt(0, 0).unwrap(),
            is_general: false,
        }
    }

    fn task(project_id: &str, title: &str, updated: &str) -> Task {
        Task {
            id: server_contract::TaskId::from_uuid(uuid::Uuid::new_v4()),
            slug: None,
            project_id: project_id.parse().unwrap(),
            parent_task_id: None,
            title: title.into(),
            description: None,
            status: TaskStatus::Pending,
            due_at: None,
            branch: None,
            worktree_path: None,
            home_dir: None,
            icon: None,
            archived_at: None,
            worktree_deleted: false,
            active_session_id: None,
            awaiting_input: false,
            created_at: at(updated),
            updated_at: at(updated),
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

    const P1: &str = "11111111-1111-1111-1111-111111111111";
    const P2: &str = "22222222-2222-2222-2222-222222222222";

    #[test]
    fn relative_time_buckets() {
        let now = at("2026-07-19T12:00:00Z");
        assert_eq!(relative_time(at("2026-07-19T11:59:30Z"), now), "now");
        assert_eq!(relative_time(at("2026-07-19T11:40:00Z"), now), "20m");
        assert_eq!(relative_time(at("2026-07-19T06:00:00Z"), now), "6h");
        assert_eq!(relative_time(at("2026-07-18T12:00:00Z"), now), "1d");
        assert_eq!(relative_time(at("2026-07-05T12:00:00Z"), now), "2w");
        // Weeks stop at a month, months at a year.
        assert_eq!(relative_time(at("2026-06-12T12:00:00Z"), now), "1mo");
        assert_eq!(relative_time(at("2026-03-01T12:00:00Z"), now), "4mo");
        assert_eq!(relative_time(at("2025-07-19T12:00:00Z"), now), "1y");
        // Future timestamps do not go negative.
        assert_eq!(relative_time(at("2026-07-19T13:00:00Z"), now), "now");
    }

    #[test]
    fn groups_tasks_under_projects_newest_first() {
        let now = at("2026-07-19T12:00:00Z");
        let projects = vec![project(P1, "alpha"), project(P2, "beta")];
        let tasks = vec![
            task(P1, "old alpha task", "2026-07-19T06:00:00Z"),
            task(P1, "new alpha task", "2026-07-19T11:00:00Z"),
            task(P2, "beta task", "2026-07-19T10:00:00Z"),
        ];

        let nav = build_nav(&projects, &tasks, now);
        // alpha's newest task (11:00) is more recent than beta's (10:00).
        assert_eq!(nav[0].name, "alpha");
        assert_eq!(nav[0].tasks[0].title, "new alpha task");
        assert_eq!(nav[0].tasks[0].relative, "1h");
        assert_eq!(nav[0].tasks[1].title, "old alpha task");
        assert_eq!(nav[1].name, "beta");
    }

    #[test]
    fn projects_without_tasks_are_dropped() {
        let now = at("2026-07-19T12:00:00Z");
        let projects = vec![project(P1, "alpha"), project(P2, "empty")];
        let tasks = vec![task(P1, "only task", "2026-07-19T11:00:00Z")];

        let nav = build_nav(&projects, &tasks, now);
        assert_eq!(nav.len(), 1);
        assert_eq!(nav[0].name, "alpha");
    }

    #[test]
    fn unknown_project_is_labeled_not_dropped() {
        let now = at("2026-07-19T12:00:00Z");
        let tasks = vec![task(P2, "orphan", "2026-07-19T11:00:00Z")];
        let nav = build_nav(&[], &tasks, now);
        assert_eq!(nav.len(), 1);
        assert_eq!(nav[0].name, "(unknown project)");
        assert_eq!(nav[0].tasks[0].title, "orphan");
    }
}
