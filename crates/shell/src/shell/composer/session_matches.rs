//! Sessions the composer's `@` popover suggests.
//!
//! A profile holds thousands of sessions and the popover repaints on every
//! keystroke and hover. The sessions are ordered and their search keys
//! lowercased once per task feed; a query's matches are filtered once per
//! query and project; a suggestion refers to its task in the shared feed
//! instead of copying it.

use std::ops::Deref;
use std::rc::Rc;

use backend_protocol::{ProjectId, Task, TaskStatus};

use crate::shell::session::TaskList;

/// A suggested session: one task of the feed, shared rather than copied.
#[derive(Clone, Debug)]
pub(in crate::shell) struct PopoverSession {
    tasks: Rc<Vec<Task>>,
    index: usize,
}

impl Deref for PopoverSession {
    type Target = Task;

    fn deref(&self) -> &Task {
        &self.tasks[self.index]
    }
}

/// The sessions matching one query, in the popover's order.
#[derive(Clone)]
pub(in crate::shell) struct SessionMatches {
    tasks: Rc<Vec<Task>>,
    indices: Rc<[usize]>,
}

impl SessionMatches {
    pub(in crate::shell) fn iter(&self) -> impl Iterator<Item = PopoverSession> + '_ {
        self.indices.iter().map(|&index| PopoverSession {
            tasks: self.tasks.clone(),
            index,
        })
    }

    #[cfg(test)]
    fn titles(&self) -> Vec<&str> {
        self.indices
            .iter()
            .map(|&index| self.tasks[index].title.as_str())
            .collect()
    }
}

/// A session that can be suggested, with its search keys lowercased.
struct Candidate {
    index: usize,
    project_id: ProjectId,
    title: String,
    id: String,
}

struct Feed {
    generation: u64,
    tasks: Rc<Vec<Task>>,
    /// Every session but cancelled ones, ordered by position then most
    /// recently updated.
    candidates: Vec<Candidate>,
}

struct LastQuery {
    project: Option<ProjectId>,
    query: String,
    indices: Rc<[usize]>,
}

/// The derived suggestions, kept until the feed, project or query changes.
#[derive(Default)]
pub(in crate::shell) struct SessionMatcher {
    feed: Option<Feed>,
    last: Option<LastQuery>,
}

impl SessionMatcher {
    /// The sessions of `project` (every project when `None`) whose title
    /// contains `query` or whose id starts with it. `query` is already
    /// trimmed and lowercased; an empty query matches every session.
    pub(in crate::shell) fn matches(
        &mut self,
        list: &TaskList,
        project: Option<ProjectId>,
        query: &str,
    ) -> SessionMatches {
        let fresh_feed = self.feed.as_ref().is_some_and(|feed| {
            feed.generation == list.generation && Rc::ptr_eq(&feed.tasks, &list.tasks)
        });
        if !fresh_feed {
            self.feed = Some(Feed::new(list));
            self.last = None;
        }
        let feed = self.feed.as_ref().expect("indexed above");
        let fresh_query = self
            .last
            .as_ref()
            .is_some_and(|last| last.project == project && last.query == query);
        if !fresh_query {
            let indices = feed
                .candidates
                .iter()
                .filter(|candidate| {
                    project.is_none_or(|project| candidate.project_id == project)
                        && (query.is_empty()
                            || candidate.title.contains(query)
                            || candidate.id.starts_with(query))
                })
                .map(|candidate| candidate.index)
                .collect();
            self.last = Some(LastQuery {
                project,
                query: query.to_owned(),
                indices,
            });
        }
        SessionMatches {
            tasks: feed.tasks.clone(),
            indices: self.last.as_ref().expect("matched above").indices.clone(),
        }
    }
}

impl Feed {
    fn new(list: &TaskList) -> Self {
        let mut candidates = list
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, task)| !matches!(task.status, TaskStatus::Cancelled))
            .map(|(index, task)| Candidate {
                index,
                project_id: task.project_id,
                title: task.title.to_lowercase(),
                id: task.id.to_string().to_lowercase(),
            })
            .collect::<Vec<_>>();
        let tasks = &list.tasks;
        candidates.sort_by(|left, right| {
            let (left, right) = (&tasks[left.index], &tasks[right.index]);
            left.sort_order
                .cmp(&right.sort_order)
                .then_with(|| right.updated_at.cmp(&left.updated_at))
        });
        Self {
            generation: list.generation,
            tasks: list.tasks.clone(),
            candidates,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use backend_protocol::TaskId;
    use chrono::TimeZone;
    use uuid::Uuid;

    fn project(n: u128) -> ProjectId {
        ProjectId::from_uuid(Uuid::from_u128(n))
    }

    fn task(n: u128, project_id: ProjectId, title: &str, minute: u32) -> Task {
        let mut task = crate::shell::optimistic_new_task_row(
            ::workspace::TabId(Uuid::from_u128(n)),
            project_id,
            title.into(),
            chrono::Utc
                .with_ymd_and_hms(2026, 12, 1, 0, minute, 0)
                .unwrap(),
        );
        task.id = TaskId::from_uuid(Uuid::from_u128(n << 96));
        task
    }

    fn list(generation: u64, tasks: Vec<Task>) -> TaskList {
        TaskList {
            generation,
            tasks: Rc::new(tasks),
        }
    }

    #[test]
    fn matches_order_by_position_then_recency_and_skip_cancelled() {
        let mut cancelled = task(4, project(1), "Gone", 9);
        cancelled.status = TaskStatus::Cancelled;
        let mut pinned = task(3, project(1), "Pinned", 0);
        pinned.sort_order = -1;
        let feed = list(
            1,
            vec![
                task(1, project(1), "Older", 1),
                task(2, project(1), "Newer", 2),
                pinned,
                cancelled,
            ],
        );
        let mut matcher = SessionMatcher::default();
        assert_eq!(
            matcher.matches(&feed, None, "").titles(),
            ["Pinned", "Newer", "Older"]
        );
    }

    #[test]
    fn matches_filter_by_project_title_and_id_prefix() {
        let feed = list(
            1,
            vec![
                task(1, project(1), "Fix the Login page", 1),
                task(2, project(2), "Login in another project", 2),
                task(3, project(1), "Write docs", 3),
            ],
        );
        let mut matcher = SessionMatcher::default();
        assert_eq!(
            matcher.matches(&feed, Some(project(1)), "login").titles(),
            ["Fix the Login page"]
        );
        let id = feed.tasks[2].id.to_string();
        assert_eq!(
            matcher.matches(&feed, Some(project(1)), &id[..8]).titles(),
            ["Write docs"]
        );
        assert_eq!(matcher.matches(&feed, None, "login").titles().len(), 2);
    }

    #[test]
    fn a_query_is_matched_once_until_its_inputs_change() {
        let feed = list(1, vec![task(1, project(1), "Alpha", 1)]);
        let mut matcher = SessionMatcher::default();
        let first = matcher.matches(&feed, None, "al");
        let again = matcher.matches(&feed, None, "al");
        assert!(Rc::ptr_eq(&first.indices, &again.indices));

        let other_query = matcher.matches(&feed, None, "alp");
        assert!(!Rc::ptr_eq(&first.indices, &other_query.indices));
        let other_project = matcher.matches(&feed, Some(project(2)), "alp");
        assert!(other_project.titles().is_empty());

        // A new feed generation is indexed again, even for the same query.
        let renamed = list(2, vec![task(1, project(1), "Beta", 1)]);
        assert!(matcher.matches(&renamed, None, "alp").titles().is_empty());
        assert_eq!(matcher.matches(&renamed, None, "be").titles(), ["Beta"]);
    }

    #[test]
    fn a_suggestion_shares_the_feed_instead_of_copying_its_task() {
        let feed = list(1, vec![task(1, project(1), "Alpha", 1)]);
        let mut matcher = SessionMatcher::default();
        let session = matcher
            .matches(&feed, None, "")
            .iter()
            .next()
            .expect("one match");
        assert_eq!(session.title, "Alpha");
        assert!(Rc::ptr_eq(&session.tasks, &feed.tasks));
    }
}
